// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! TSSI (TX power closed loop) set-up of a channel: what Linux rtw89
//! `rtw8852c_tssi` and `rtw8852c_tssi_scan` (rtw8852c_rfk.c) write for
//! PHY 0 without DBCC (path A, then path B), and the TX power tracking
//! tables `_tssi_set_tmeter_tbl` reads.
//!
//! `rtw8852c_tssi`:
//!
//! 1. `_tssi_disable`: the disable table of A, then B; TSSI mode off.
//! 2. Per path: `_tssi_set_sys` (the common table, the ADC clock for the
//!    bandwidth, the 2.4 GHz or 5 GHz table; 6 GHz takes the 5 GHz one),
//!    `_tssi_ini_txpwr_ctrl_bb`, `_tssi_ini_txpwr_ctrl_bb_he_tb`,
//!    `_tssi_set_dck`, `_tssi_set_bbgain_split`, `_tssi_set_tmeter_tbl`,
//!    `_tssi_slope_cal_org`, `_tssi_set_aligk_default` (2.4, 5 or 6 GHz),
//!    `_tssi_set_slope`, `_tssi_run_slope`.
//! 3. `_tssi_enable`: per path the track, moving-average and enable tables;
//!    the base thermal value is the thermal average; TSSI mode on.
//! 4. `_tssi_set_efuse_to_de` (in `channel`).
//!
//! `rtw8852c_tssi_scan` (the band-changed hook of a channel switch) runs
//! only while both paths are in TSSI mode, and per path only `_tssi_set_sys`,
//! `_tssi_set_dck`, `_tssi_set_tmeter_tbl`, `_tssi_slope_cal_org` and
//! `_tssi_set_aligk_default`.
//!
//! Every step is a table or a plain write: nothing is read and nothing is
//! polled, so the lists are pushed onto the caller's `Prog`.
//!
//! The thermal table (`_tssi_set_tmeter_tbl`) comes from the firmware
//! file's TXPWR_TRK element (id 18) when it has one
//! (`rtw89_build_txpwr_trk_tbl_from_elm`), else from the compiled-in
//! `rtw89_8852c_trk_cfg`, as in Linux.

use crate::chan::{Band, Bw, Chan, Subband};
use crate::fw::{Container, Element};
use crate::prog::{Act, Prog};
use crate::rfk_tables_8852c as t;
use crate::tssi_dpk_regs as x;
use crate::txpwr_tables_8852c as tt;

/// RTW89_FW_TXPWR_TRK_TYPE_NR (the enum's count member).
pub const TRK_TYPE_NR: usize = 16;
const SW: usize = x::DELTA_SWINGIDX_SIZE;

/// `_tssi_set_tmeter_tbl`: an efuse thermal value of 0xff means "not
/// calibrated": the meter is set to 32 and the offsets to 0.
pub const THERMAL_BLANK: u8 = 0xff;
pub const THERMAL_DEFAULT: u32 = 32;

/// Where one tracking type's rows live.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Rows<'a> {
    Builtin(&'static [[i8; SW]]),
    /// `count` rows of DELTA_SWINGIDX_SIZE bytes from the element.
    Fw(&'a [u8]),
}

/// `struct rtw89_fw_txpwr_track_cfg`: `delta[type]` -> rows of 30 values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrkCfg<'a> {
    delta: [Option<Rows<'a>>; TRK_TYPE_NR],
    /// Built from the firmware's TXPWR_TRK element.
    pub from_firmware: bool,
}

/// Why `rtw89_build_txpwr_trk_tbl_from_elm` refused the element. In Linux
/// either error fails `rtw89_fw_recognize_elements`, and with it the probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrkError {
    /// -ENOENT: the bitmap lacks a type the chip needs (needed, got).
    Bitmap(u32, u32),
    /// -EFAULT: the rows run past the element (rows so far, size).
    Size(u32, u32),
    /// The element is shorter than its bitmap word (Linux would read it
    /// anyway).
    Short,
}

/// RTW89_DEFAULT_NEEDED_FW_TXPWR_TRK_{6,5,2}GHZ: the 8852C has all bands.
pub const NEEDED_TRK_BITMAP: u32 = 0xffff;

impl TrkCfg<'static> {
    /// `rtw89_8852c_trk_cfg`.
    pub fn builtin() -> Self {
        let mut delta = [None; TRK_TYPE_NR];
        for (ty, rows) in tt::RTW89_8852C_TRK_CFG.iter() { delta[*ty] = Some(Rows::Builtin(rows)); }
        Self { delta, from_firmware: false }
    }
}

impl<'a> TrkCfg<'a> {
    /// rtw89_build_txpwr_trk_tbl_from_elm for one element: `Ok(None)` when
    /// it is for another chip variant (Linux ignores it).
    pub fn from_element(e: &Element<'a>, chip_aid: u16) -> Result<Option<Self>, TrkError> {
        if e.aid != 0 && e.aid != chip_aid { return Ok(None); }
        let b = e.body;
        if b.len() < 8 { return Err(TrkError::Short); }
        let mut bitmap = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        if bitmap & NEEDED_TRK_BITMAP != NEEDED_TRK_BITMAP { return Err(TrkError::Bitmap(NEEDED_TRK_BITMAP, bitmap)); }
        let contents = &b[8..];
        let size = contents.len() as u32;
        let mut delta = [None; TRK_TYPE_NR];
        let mut offset = 0u32;
        let mut ty = 0usize;
        while bitmap != 0 {
            if bitmap & 1 != 0 {
                let rows = if ty <= x::__RTW89_FW_TXPWR_TRK_TYPE_6GHZ_MAX {
                    4
                } else if (x::__RTW89_FW_TXPWR_TRK_TYPE_5GHZ_START..=x::__RTW89_FW_TXPWR_TRK_TYPE_5GHZ_MAX).contains(&ty) {
                    3
                } else if (x::__RTW89_FW_TXPWR_TRK_TYPE_2GHZ_START..=x::__RTW89_FW_TXPWR_TRK_TYPE_2GHZ_MAX).contains(&ty) {
                    1
                } else {
                    break;
                };
                let start = offset as usize * SW;
                offset += rows;
                if offset * SW as u32 > size { return Err(TrkError::Size(offset, size)); }
                delta[ty] = Some(Rows::Fw(&contents[start..offset as usize * SW]));
            }
            ty += 1;
            bitmap >>= 1;
        }
        Ok(Some(Self { delta, from_firmware: true }))
    }

    /// The firmware file's TXPWR_TRK elements, in order (the last one taken
    /// wins, as Linux overwrites `elm_info->txpwr_trk`). `Ok(None)`: the
    /// file has none for this chip; Linux then uses `rtw89_8852c_trk_cfg`.
    pub fn from_firmware(container: &Container<'a>, chip_aid: u16) -> Result<Option<Self>, TrkError> {
        let mut out = None;
        for e in container.elements() {
            if e.id != x::RTW89_FW_ELEMENT_ID_TXPWR_TRK { continue; }
            if let Some(c) = Self::from_element(&e, chip_aid)? { out = Some(c); }
        }
        Ok(out)
    }

    /// `trk->delta[ty][row]` (zeros where Linux would hold no table; the
    /// 8852C always has all of them).
    pub fn row(&self, ty: usize, row: usize) -> [i8; SW] {
        let mut out = [0i8; SW];
        match self.delta.get(ty).copied().flatten() {
            Some(Rows::Builtin(r)) => if let Some(v) = r.get(row) { out = *v; },
            Some(Rows::Fw(bytes)) => {
                if let Some(v) = bytes.get(row * SW..(row + 1) * SW) {
                    for (o, b) in out.iter_mut().zip(v) { *o = *b as i8; }
                }
            }
            None => {}
        }
        out
    }

    /// _tssi_set_tmeter_tbl's choice of tables: ((up, down) of path A,
    /// (up, down) of path B). Linux's switch has no 5 GHz band 2 case
    /// (the subband does not exist) and sends `default` to 2.4 GHz.
    pub fn select(&self, subband: Subband) -> (([i8; SW], [i8; SW]), ([i8; SW], [i8; SW])) {
        use crate::tssi_dpk_regs::*;
        let (ap, an, bp, bn, row) = match subband {
            Subband::Ch2g => (RTW89_FW_TXPWR_TRK_TYPE_2GA_P, RTW89_FW_TXPWR_TRK_TYPE_2GA_N, RTW89_FW_TXPWR_TRK_TYPE_2GB_P,
                RTW89_FW_TXPWR_TRK_TYPE_2GB_N, 0),
            Subband::Ch5gBand1 | Subband::Ch5gBand3 | Subband::Ch5gBand4 => {
                let row = match subband { Subband::Ch5gBand1 => 0, Subband::Ch5gBand3 => 1, _ => 2 };
                (RTW89_FW_TXPWR_TRK_TYPE_5GA_P, RTW89_FW_TXPWR_TRK_TYPE_5GA_N, RTW89_FW_TXPWR_TRK_TYPE_5GB_P,
                    RTW89_FW_TXPWR_TRK_TYPE_5GB_N, row)
            }
            _ => {
                let row = match subband {
                    Subband::Ch6gIdx0 | Subband::Ch6gIdx1 => 0,
                    Subband::Ch6gIdx2 | Subband::Ch6gIdx3 => 1,
                    Subband::Ch6gIdx4 | Subband::Ch6gIdx5 => 2,
                    _ => 3,
                };
                (RTW89_FW_TXPWR_TRK_TYPE_6GA_P, RTW89_FW_TXPWR_TRK_TYPE_6GA_N, RTW89_FW_TXPWR_TRK_TYPE_6GB_P,
                    RTW89_FW_TXPWR_TRK_TYPE_6GB_N, row)
            }
        };
        ((self.row(ap, row), self.row(an, row)), (self.row(bp, row), self.row(bn, row)))
    }
}

/// _tssi_set_tmeter_tbl's 64 offsets (`thm_ofst`): entries 0..31 are the
/// negated "down" values 0, 1, .., 29, 29, 29; entries 63 down to 32 the
/// "up" values 1, 2, .., 29, 29, 29, 29. Packed four per word, entry 4i in
/// the low byte (RTW8852C_TSSI_GET_VAL).
pub fn tmeter_words(up: &[i8; SW], down: &[i8; SW]) -> [u32; 16] {
    let mut ofst = [0i8; 64];
    let mut i = 0;
    for o in ofst.iter_mut().take(32) {
        *o = if i < SW { let v = down[i].wrapping_neg(); i += 1; v } else { down[SW - 1].wrapping_neg() };
    }
    let mut i = 1;
    for j in (32..64).rev() {
        ofst[j] = if i < SW { let v = up[i]; i += 1; v } else { up[SW - 1] };
    }
    let mut w = [0u32; 16];
    for (n, word) in w.iter_mut().enumerate() {
        for b in 0..4 { *word |= (ofst[4 * n + b] as u8 as u32) << (8 * b); }
    }
    w
}

/// What `_tssi_set_tmeter_tbl` writes for a channel and path: the efuse
/// thermal value and the 16 offset words (zeros when the thermal value is
/// blank). Worked out when the switch is made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tmeter {
    pub thermal: [u8; 2],
    pub words: [[u32; 16]; 2],
}

impl Tmeter {
    pub fn new(trk: &TrkCfg, ch: &Chan, efuse_thermal: [u8; 2]) -> Self {
        let (a, b) = trk.select(ch.subband);
        let mut words = [tmeter_words(&a.0, &a.1), tmeter_words(&b.0, &b.1)];
        for p in 0..2 { if efuse_thermal[p] == THERMAL_BLANK { words[p] = [0; 16]; } }
        Self { thermal: efuse_thermal, words }
    }
}

/// What TSSI keeps between switches (`struct rtw89_tssi_info`, the part
/// the channel set-up writes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TssiState {
    /// `tssi_info->base_thermal`: the thermal averages when TSSI was enabled.
    pub base_thermal: [u8; 2],
}

const fn tbl(path: usize, a: &'static [crate::rfk::Def], b: &'static [crate::rfk::Def]) -> Act {
    Act::Table(if path == 0 { a } else { b })
}

/// _tssi_disable (PHY 0, no DBCC): the tables of A then B. The caller
/// clears TSSI mode.
pub fn push_disable(prog: &mut Prog) {
    prog.push(Act::Table(&t::TSSI_DISABLE_DEFS_A));
    prog.push(Act::Table(&t::TSSI_DISABLE_DEFS_B));
}

/// _tssi_set_sys.
fn push_set_sys(prog: &mut Prog, ch: &Chan, p: usize) {
    prog.push(Act::Table(&t::TSSI_SYS_DEFS));
    let clk = match ch.bw { Bw::B80 => 0x1, Bw::B160 => 0x2, _ => 0x0 };
    let two = ch.band == Band::G2;
    if p == 0 {
        prog.push(Act::Bb(x::R_P0_TSSI_ADC_CLK, x::B_P0_TSSI_ADC_CLK, clk));
        prog.push(Act::Table(if two { &t::TSSI_SYS_DEFS_2G_A } else { &t::TSSI_SYS_DEFS_5G_A }));
    } else {
        prog.push(Act::Bb(x::R_P1_TSSI_ADC_CLK, x::B_P1_TSSI_ADC_CLK, clk));
        prog.push(Act::Table(if two { &t::TSSI_SYS_DEFS_2G_B } else { &t::TSSI_SYS_DEFS_5G_B }));
    }
}

/// _tssi_set_dck.
fn push_set_dck(prog: &mut Prog, ch: &Chan, p: usize) {
    let two = ch.band == Band::G2;
    if p == 0 {
        prog.push(Act::Table(&t::TSSI_DCK_DEFS_A));
        prog.push(Act::Table(if two { &t::TSSI_DCK_DEFS_2G_A } else { &t::TSSI_DCK_DEFS_5G_A }));
    } else {
        prog.push(Act::Table(&t::TSSI_DCK_DEFS_B));
        prog.push(Act::Table(if two { &t::TSSI_DCK_DEFS_2G_B } else { &t::TSSI_DCK_DEFS_5G_B }));
    }
}

/// _tssi_set_tmeter_tbl.
fn push_tmeter(prog: &mut Prog, tm: &Tmeter, p: usize) {
    let (tmeter, dis, trk, val, rfctm, rfval, rdy, base) = if p == 0 {
        (x::R_P0_TMETER, x::B_P0_TMETER_DIS, x::B_P0_TMETER_TRK, x::B_P0_TMETER, x::R_P0_RFCTM, x::B_P0_RFCTM_VAL,
            x::R_P0_RFCTM_RDY, x::R_P0_TSSI_BASE)
    } else {
        (x::R_P1_TMETER, x::B_P1_TMETER_DIS, x::B_P1_TMETER_TRK, x::B_P1_TMETER, x::R_P1_RFCTM, x::B_P1_RFCTM_VAL,
            x::R_P1_RFCTM_RDY, x::R_TSSI_THOF)
    };
    prog.push(Act::Bb(tmeter, dis, 0x0));
    prog.push(Act::Bb(tmeter, trk, 0x1));
    let th = if tm.thermal[p] == THERMAL_BLANK { THERMAL_DEFAULT } else { tm.thermal[p] as u32 };
    prog.push(Act::Bb(tmeter, val, th));
    prog.push(Act::Bb(rfctm, rfval, th));
    for (i, w) in tm.words[p].iter().enumerate() { prog.push(Act::Bb(base + 4 * i as u32, x::MASKDWORD, *w)); }
    prog.push(Act::Bb(rfctm, rdy, 0x1));
    prog.push(Act::Bb(rfctm, rdy, 0x0));
}

/// _tssi_slope_cal_org.
fn push_slope_cal_org(prog: &mut Prog, ch: &Chan, p: usize) {
    let two = ch.band == Band::G2;
    prog.push(if p == 0 {
        Act::Table(if two { &t::TSSI_SLOPE_CAL_ORG_DEFS_2G_A } else { &t::TSSI_SLOPE_CAL_ORG_DEFS_5G_A })
    } else {
        Act::Table(if two { &t::TSSI_SLOPE_CAL_ORG_DEFS_2G_B } else { &t::TSSI_SLOPE_CAL_ORG_DEFS_5G_B })
    });
}

/// _tssi_set_aligk_default.
fn push_aligk_default(prog: &mut Prog, ch: &Chan, p: usize) {
    let tbl: &'static [crate::rfk::Def] = match (p, ch.band) {
        (0, Band::G2) => &t::TSSI_SET_ALIGK_DEFAULT_DEFS_2G_A,
        (0, Band::G6) => &t::TSSI_SET_ALIGK_DEFAULT_DEFS_6G_A,
        (0, _) => &t::TSSI_SET_ALIGK_DEFAULT_DEFS_5G_A,
        (_, Band::G2) => &t::TSSI_SET_ALIGK_DEFAULT_DEFS_2G_B,
        (_, Band::G6) => &t::TSSI_SET_ALIGK_DEFAULT_DEFS_6G_B,
        _ => &t::TSSI_SET_ALIGK_DEFAULT_DEFS_5G_B,
    };
    prog.push(Act::Table(tbl));
}

/// The per-path part of `rtw8852c_tssi` (`scan` false) or of
/// `rtw8852c_tssi_scan` (`scan` true).
pub fn push_path(prog: &mut Prog, ch: &Chan, tm: &Tmeter, p: usize, scan: bool) {
    push_set_sys(prog, ch, p);
    if !scan {
        prog.push(tbl(p, &t::TSSI_TXPWR_CTRL_BB_DEFS_A, &t::TSSI_TXPWR_CTRL_BB_DEFS_B));
        prog.push(tbl(p, &t::TSSI_TXPWR_CTRL_BB_HE_TB_DEFS_A, &t::TSSI_TXPWR_CTRL_BB_HE_TB_DEFS_B));
    }
    push_set_dck(prog, ch, p);
    if !scan { prog.push(tbl(p, &t::TSSI_SET_BBGAIN_SPLIT_A, &t::TSSI_SET_BBGAIN_SPLIT_B)); }
    push_tmeter(prog, tm, p);
    push_slope_cal_org(prog, ch, p);
    push_aligk_default(prog, ch, p);
    if !scan {
        prog.push(tbl(p, &t::TSSI_SLOPE_DEFS_A, &t::TSSI_SLOPE_DEFS_B));
        prog.push(tbl(p, &t::TSSI_RUN_SLOPE_DEFS_A, &t::TSSI_RUN_SLOPE_DEFS_B));
    }
}

/// _tssi_enable (PHY 0, no DBCC): per path the track, moving-average and
/// enable tables. The caller sets TSSI mode and the base thermal values.
pub fn push_enable(prog: &mut Prog) {
    for p in 0..2 {
        prog.push(tbl(p, &t::TSSI_TRACK_DEFS_A, &t::TSSI_TRACK_DEFS_B));
        prog.push(tbl(p, &t::TSSI_TXAGC_OFST_MV_AVG_DEFS_A, &t::TSSI_TXAGC_OFST_MV_AVG_DEFS_B));
        prog.push(tbl(p, &t::TSSI_ENABLE_DEFS_A, &t::TSSI_ENABLE_DEFS_B));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tmeter_packing_follows_linux() {
        let mut up = [0i8; SW];
        let mut down = [0i8; SW];
        for i in 0..SW { up[i] = i as i8; down[i] = (i as i8) + 1; }
        let w = tmeter_words(&up, &down);
        // thm_ofst[0..4] = -1, -2, -3, -4.
        assert_eq!(w[0], 0xfcfdfeff);
        // thm_ofst[28..32] = -29, -30, -30, -30.
        assert_eq!(w[7], 0xe2e2e2e3);
        // thm_ofst[32..36] = 29, 29, 29, 29 (j = 34, 33, 32 repeat the last).
        assert_eq!(w[8], 0x1d1d1d1d);
        // thm_ofst[60..64] = 4, 3, 2, 1.
        assert_eq!(w[15], 0x01020304);
    }
}
