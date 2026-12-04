// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! Pixel clock readout and refresh changes on a running head (slice A5a).
//!
//! On a DisplayPort/eDP stream DCN makes the pixel clock with a DTO in DCCG:
//! DP_DTOn_PHASE / DP_DTOn_MODULO of the DP reference clock. amdgpu's
//! `dcn31_program_pix_clk` writes PHASE = pixel clock in Hz and MODULO = DPREFCLK
//! in Hz, and `get_dp_dto_frequency_100hz` reads PHASE back as the pixel clock on
//! that agreement with the VBIOS. With ODM combine the DTO runs at the rate of
//! one OTG input segment, so the stream's clock is PHASE times the segment count
//! (amdgpu's boot-timing check multiplies the same way); OTG H_TOTAL stays in
//! stream pixels. SexOS reads it back for an exact clock without the EDID.
//!
//! The refresh changes without a modeset: the link, the pixel clock and every
//! line stay the same and only the vertical total grows (a longer front porch),
//! through the OTG's variable-refresh limits exactly as amdgpu's DRR programs them. So a panel lit at 165 Hz runs 120, 100, 60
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

/// OTG vertical total limits and their control (same offsets DCN 2.1 to 3.5.1).
pub const OTG_V_TOTAL_MIN: u32 = 0x1B30;
pub const OTG_V_TOTAL_MAX: u32 = 0x1B31;
pub const OTG_V_TOTAL_CONTROL: u32 = 0x1B33;
pub const V_TOTAL_MIN_SEL: u32 = 1 << 0;
pub const V_TOTAL_MAX_SEL: u32 = 1 << 1;
pub const FORCE_LOCK_ON_EVENT: u32 = 1 << 4;
/// DCN 2.x only; DCN 3.x always applies the mask ("MIN_MASK_EN is gone").
pub const SET_V_TOTAL_MIN_MASK_EN: u32 = 1 << 7;
pub const SET_V_TOTAL_MIN_MASK: u32 = 0xFFFF_0000;
/// DCN 3.5 only: where a long frame's vertical count stops (amdgpu writes max V_TOTAL - 1, 0).
pub const OTG_V_COUNT_STOP_CONTROL: u32 = 0x1B34;
pub const OTG_V_COUNT_STOP_CONTROL2: u32 = 0x1B35;
/// OTG_DOUBLE_BUFFER_CONTROL: 0x1B5C on DCN 3.5, 0x1B5B on 3.1 and 2.x.
pub const fn otg_double_buffer_control(l: Layout) -> u32 { match l { Layout::Dcn35 => 0x1B5C, _ => 0x1B5B } }
/// DRR (2.x: RANGE) timing double-buffer mode, bits 25:24; 2 = latch at start of frame.
pub const DRR_DBUF_MODE_MASK: u32 = 0x0300_0000;
pub const DRR_DBUF_MODE_FRAME: u32 = 0x0200_0000;
pub const DRR_DBUF_UPDATE_PENDING: u32 = 1 << 4;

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

/// ODMn_OPTC_DATA_SOURCE_SELECT (every DCN 2.1 to 3.5.1 layout; stride 0x10 per OTG).
pub const OPTC_DATA_SOURCE_SELECT: u32 = 0x1ACB;
pub const ODM_STRIDE: u32 = 0x10;
pub const NUM_OF_INPUT_SEGMENT: u32 = 0x3;
pub const SEG1_SRC_SEL_SHIFT: u32 = 20;

/// OTG input segments (ODM pipes) as amdgpu's `optc2_get_optc_source` reads them on
/// DCN 3.x: field value 1 is two segments, anything else one, and SEG1 = 0xF means
/// one whatever the field says (VBIOS does not always update it).
pub fn odm_segments(m: &mut impl Mmio, otg_index: u32) -> u32 {
    let v = m.read(at(OPTC_DATA_SOURCE_SELECT + otg_index * ODM_STRIDE));
    if v & NUM_OF_INPUT_SEGMENT == 1 && (v >> SEG1_SRC_SEL_SHIFT) & 0xF != 0xF { 2 } else { 1 }
}

/// The stream's pixel clock in kHz: the DTO times the ODM segment count.
pub fn stream_pixel_khz(m: &mut impl Mmio, otg_index: u32) -> Option<u32> {
    let d = read_dto(m, otg_index);
    d.pixel_khz().map(|k| k * odm_segments(m, otg_index))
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

/// The OTG's vertical-total state as firmware left it, to give back on release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saved { pub control: u32, pub min: u32, pub max: u32, pub dbuf: u32, pub stop: Option<(u32, u32)> }

pub fn save(m: &mut impl Mmio, asic: &Asic, otg_index: u32) -> Saved {
    let r = |m: &mut _, reg| Mmio::read(m, otg(otg_index, reg));
    Saved { control: r(m, OTG_V_TOTAL_CONTROL), min: r(m, OTG_V_TOTAL_MIN), max: r(m, OTG_V_TOTAL_MAX),
        dbuf: r(m, otg_double_buffer_control(asic.layout)) & DRR_DBUF_MODE_MASK,
        stop: (asic.layout == Layout::Dcn35).then(|| (r(m, OTG_V_COUNT_STOP_CONTROL), r(m, OTG_V_COUNT_STOP_CONTROL2))) }
}

/// Run a running OTG at a fixed vertical total the way amdgpu's DRR does it
/// (`optc1/optc31/optc35_set_drr` with min = max): timing double-buffered to the
/// start of a frame (`optc3_tg_init`), V_TOTAL_MIN = V_TOTAL_MAX = total - 1 and
/// the OTG told to use them (MIN_SEL, MAX_SEL, no lock-on-event, no early-end
/// mask), V_COUNT_STOP at its maximum on DCN 3.5. V_TOTAL itself, firmware's
/// timing, is left alone. Then waits (bounded by `budget` reads) for the update to
/// latch, as `optc3_wait_drr_doublebuffer_pending_clear` does.
pub fn apply(m: &mut impl Mmio, asic: &Asic, otg_index: u32, vtotal: u32, budget: u32) -> Result<(), Refusal> {
    if vtotal < 2 || vtotal > FIELD15 + 1 { return Err(Refusal::TooLong); }
    let dbuf = otg(otg_index, otg_double_buffer_control(asic.layout));
    m.modify(dbuf, DRR_DBUF_MODE_MASK, DRR_DBUF_MODE_FRAME);
    m.write(otg(otg_index, OTG_V_TOTAL_MAX), vtotal - 1);
    m.write(otg(otg_index, OTG_V_TOTAL_MIN), vtotal - 1);
    let clear = FORCE_LOCK_ON_EVENT | SET_V_TOTAL_MIN_MASK | if asic.layout == Layout::Dcn20 { SET_V_TOTAL_MIN_MASK_EN } else { 0 };
    m.modify(otg(otg_index, OTG_V_TOTAL_CONTROL), clear, V_TOTAL_MIN_SEL | V_TOTAL_MAX_SEL);
    if asic.layout == Layout::Dcn35 {
        m.write(otg(otg_index, OTG_V_COUNT_STOP_CONTROL), FIELD15);
        m.write(otg(otg_index, OTG_V_COUNT_STOP_CONTROL2), 0);
    }
    crate::wait_for(m, dbuf, DRR_DBUF_UPDATE_PENDING, 0, budget).map(|_| ()).map_err(|e| Refusal::Device(e))
}

/// Give the OTG back the vertical-total state `save` read.
pub fn restore(m: &mut impl Mmio, asic: &Asic, otg_index: u32, s: &Saved, budget: u32) -> Result<(), Refusal> {
    let dbuf = otg(otg_index, otg_double_buffer_control(asic.layout));
    m.modify(dbuf, DRR_DBUF_MODE_MASK, DRR_DBUF_MODE_FRAME);
    m.write(otg(otg_index, OTG_V_TOTAL_MAX), s.max);
    m.write(otg(otg_index, OTG_V_TOTAL_MIN), s.min);
    m.write(otg(otg_index, OTG_V_TOTAL_CONTROL), s.control);
    if let Some((a, b)) = s.stop {
        m.write(otg(otg_index, OTG_V_COUNT_STOP_CONTROL), a);
        m.write(otg(otg_index, OTG_V_COUNT_STOP_CONTROL2), b);
    }
    let r = crate::wait_for(m, dbuf, DRR_DBUF_UPDATE_PENDING, 0, budget).map(|_| ()).map_err(|e| Refusal::Device(e));
    m.modify(dbuf, DRR_DBUF_MODE_MASK, s.dbuf);
    r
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
