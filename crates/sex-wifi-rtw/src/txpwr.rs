// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! TX power: what Linux rtw89 writes for the RTL8852C when a channel is set
//! (`__rtw89_set_channel` calls `chip->ops->set_txpwr` =
//! `rtw8852c_set_txpwr` between the channel setup and help exit) and when
//! the regulatory domain changes (`rtw89_regd_notifier` ->
//! `rtw89_core_set_chip_txpwr`). `rtw8852c_set_txpwr` is, in order:
//!
//! 1. `rtw89_phy_set_txpwr_byrate`: the by-rate powers of the band, 4 per
//!    word, from `R_AX_PWR_BY_RATE` (11 words: 1SS CCK, OFDM, MCS, HE DCM,
//!    then 2SS MCS, HE DCM);
//! 2. `rtw89_phy_set_txpwr_offset`: the 5 rate-family offsets, 4 bits each,
//!    into `R_AX_PWR_RATE_OFST_CTRL` bits 19:0;
//! 3. `rtw8852c_set_tx_shape`: on 2.4 GHz the CCK DFIR filter (flat, sharp,
//!    or channel 14's), the TSSI band-edge setting for OFDM
//!    (`rtw89_phy_tssi_ctrl_set_bandedge_cfg`), the DAC compensation after
//!    DPD on;
//! 4. `rtw89_phy_set_txpwr_limit`: per TX count a 40-byte page from
//!    `R_AX_PWR_LMT` (20 words);
//! 5. `rtw89_phy_set_txpwr_limit_ru`: per TX count a 24-byte page from
//!    `R_AX_PWR_RU_LMT` (12 words);
//! 6. `rtw8852c_set_txpwr_diff`: the TX power reference with the antenna
//!    gain difference (`rtw8852c_set_txpwr_ref`);
//! 7. `rtw8852c_set_txpwr_sar_diff`: the SAR cap per path (`R_TXPWRB`).
//!
//! The data is `Rfe`: `rtw89_8852c_dflt_parms` (the 8852C has no
//! `rfe_parms_conf`, so every RFE type uses it), generated into
//! `txpwr_tables_8852c`, with the tables the firmware file's TX power
//! elements carry put in its place, as `rtw89_load_rfe_data_from_fw` does
//! (the pinned `rtw8852c_fw-1.bin` / `-2.bin` carry them; the 8852CE has no
//! board element file). The regulation comes from `Regulatory`, Linux's
//! `rtwdev->regulatory`, looked up in the firmware's REGD map when it has
//! one, else in `rtw89_regd_map`.
//!
//! What Linux does with no SAR, TAS or antenna-gain configuration is what
//! this module does, always: the SAR query answers
//! `RTW89_SAR_TXPWR_MAC_MAX` (no SAR source), the antenna gain never applies
//! (`rtw89_can_apply_ant_gain` needs `ant_gain->regd_enabled`, which only an
//! ACPI antenna-gain table sets, besides `has_da`), and TAS only acts
//! through SAR.

use crate::chan::{Band, Bw, Chan};
use crate::dm::txpwr_ref_word;
use crate::prog::{Act, Prog, Run};
use crate::txpwr_regs as x;
use crate::txpwr_tables_8852c as t;
use crate::Mmio;

// ---- chip factors and Linux's unit conversions (phy.h, sar.h) ----

/// rtw8852c_chip_info: txpwr_factor_bb / _rf / _mac.
pub const TXPWR_FACTOR_BB: u32 = 3;
pub const TXPWR_FACTOR_RF: u32 = 2;
pub const TXPWR_FACTOR_MAC: u32 = 1;
/// sar.h.
pub const RTW89_SAR_TXPWR_MAC_MAX: i8 = 63;
pub const RTW89_SAR_TXPWR_MAC_MIN: i8 = -64;

/// rtw89_phy_txpwr_rf_to_mac (arithmetic shift of an s8).
pub const fn rf_to_mac(v: i8) -> i8 { v >> (TXPWR_FACTOR_RF - TXPWR_FACTOR_MAC) }
/// rtw89_phy_txpwr_mac_to_rf.
pub const fn mac_to_rf(v: i8) -> i16 { (v as i16) << (TXPWR_FACTOR_RF - TXPWR_FACTOR_MAC) }
/// rtw89_phy_txpwr_rf_to_bb (the result cut to s8, as Linux returns it).
pub const fn rf_to_bb(v: i8) -> i8 { ((v as i16) << (TXPWR_FACTOR_BB - TXPWR_FACTOR_RF)) as i8 }
/// rtw89_phy_txpwr_dbm_to_mac.
pub const fn dbm_to_mac(dbm: i8) -> i8 {
    let v = ((dbm as i32) << TXPWR_FACTOR_MAC) as i16;
    if v < -64 { -64 } else if v > 63 { 63 } else { v as i8 }
}
/// rtw89_phy_txpwr_dbm_without_tolerance.
pub const fn dbm_without_tolerance(dbm: i8) -> i8 {
    const TSSI_DEVIATION_POINT: i8 = 0;
    const TSSI_MAX_DEVIATION: i8 = 2;
    if dbm <= TSSI_DEVIATION_POINT { dbm - TSSI_MAX_DEVIATION } else { dbm }
}

// ---- enum rtw89_rate_section, rtw89_ru_bandwidth (core.h) ----

pub const RTW89_RS_CCK: u8 = 0;
pub const RTW89_RS_OFDM: u8 = 1;
pub const RTW89_RS_MCS: u8 = 2;
pub const RTW89_RS_HEDCM: u8 = 3;
pub const RTW89_RS_OFFSET: u8 = 4;
pub const RTW89_RU26: u8 = 0;
pub const RTW89_RU52: u8 = 1;
pub const RTW89_RU106: u8 = 2;
/// RTW89_RATE_OFFSET_NUM_AX (HE, VHT, HT, OFDM, CCK).
pub const RTW89_RATE_OFFSET_NUM_AX: usize = 5;
/// rtw89_rs_idx_num_ax / rtw89_rs_nss_num_ax for CCK, OFDM, MCS, HE DCM.
const RS_IDX_NUM: [usize; 4] = [x::RTW89_RATE_CCK_NUM, x::RTW89_RATE_OFDM_NUM, x::RTW89_RATE_MCS_NUM_AX, x::RTW89_RATE_HEDCM_NUM];
const RS_NSS_NUM: [u8; 4] = [1, 1, 4, 2];
/// rtw8852c_chip_info.rf_path_num: the NSS and TX-count loops.
pub const RF_PATH_NUM: u8 = 2;

/// Words `rtw89_phy_set_txpwr_byrate_ax` writes for two paths.
pub const BYRATE_WORDS: usize = 11;
pub const LMT_WORDS: usize = x::RTW89_TXPWR_LMT_PAGE_SIZE_AX / 4;
pub const LMT_RU_WORDS: usize = x::RTW89_TXPWR_LMT_RU_PAGE_SIZE_AX / 4;

// ---- firmware TX power elements (fw.c, fw.h, core.h) ----

/// `struct rtw89_txpwr_conf`: one TX power element taken from the firmware
/// file (`__rtw89_fw_txpwr_element`; the REGD element has the same header
/// with `rsvd2` where `rfe_type` is).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Conf<'a> {
    pub rfe_type: u8,
    pub ent_sz: u8,
    pub num_ents: u32,
    /// The element's bytes after its 8-byte header.
    pub content: &'a [u8],
}

impl<'a> Conf<'a> {
    /// The element header from an element body (`fw::Element::body`).
    pub fn parse(body: &'a [u8]) -> Option<Self> {
        let h = body.get(..8)?;
        Some(Self { rfe_type: h[2], ent_sz: h[3], num_ents: u32::from_le_bytes([h[4], h[5], h[6], h[7]]),
            content: &body[8..] })
    }

    /// The whole entries the element holds, at most `num_ents`. Linux walks
    /// `num_ents * ent_sz` bytes on trust; this stops at the element's end.
    fn chunks(&self) -> impl Iterator<Item = &'a [u8]> + 'a {
        let sz = (self.ent_sz as usize).max(1);
        // ent_sz 0: Linux's loop ends at once (end == start); so does this.
        let n = if self.ent_sz == 0 { 0 } else { self.num_ents as usize };
        self.content.chunks_exact(sz).take(n)
    }

    /// Whether every one of `num_ents` entries is inside the element.
    pub fn whole(&self) -> bool {
        self.ent_sz != 0 && (self.num_ents as usize).checked_mul(self.ent_sz as usize).is_some_and(|n| n <= self.content.len())
    }

    /// rtw89_for_each_in_txpwr_conf with `__fw_txpwr_entry_acceptable`:
    /// each entry copied into a zeroed `N`-byte struct (`min(N, ent_sz)`
    /// bytes); an entry longer than the struct is skipped unless its extra
    /// bytes are all zero.
    pub fn for_each<const N: usize>(&self, mut f: impl FnMut([u8; N])) {
        for c in self.chunks() {
            if c.len() > N && c[N..].iter().any(|b| *b != 0) { continue; }
            let mut e = [0u8; N];
            let k = c.len().min(N);
            e[..k].copy_from_slice(&c[..k]);
            f(e);
        }
    }
}

/// Which `rtw89_rfe_data` slot an element ID fills.
#[derive(Clone, Copy)]
enum Slot { Byrate, Lmt(usize), LmtRu(usize), DaLmt(usize), DaLmtRu(usize), TxShape, TxShapeRu }

const fn slot_of(id: u32) -> Option<Slot> {
    Some(match id {
        x::RTW89_FW_ELEMENT_ID_TXPWR_BYRATE => Slot::Byrate,
        x::RTW89_FW_ELEMENT_ID_TXPWR_LMT_2GHZ => Slot::Lmt(0),
        x::RTW89_FW_ELEMENT_ID_TXPWR_LMT_5GHZ => Slot::Lmt(1),
        x::RTW89_FW_ELEMENT_ID_TXPWR_LMT_6GHZ => Slot::Lmt(2),
        x::RTW89_FW_ELEMENT_ID_TXPWR_LMT_RU_2GHZ => Slot::LmtRu(0),
        x::RTW89_FW_ELEMENT_ID_TXPWR_LMT_RU_5GHZ => Slot::LmtRu(1),
        x::RTW89_FW_ELEMENT_ID_TXPWR_LMT_RU_6GHZ => Slot::LmtRu(2),
        x::RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_2GHZ => Slot::DaLmt(0),
        x::RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_5GHZ => Slot::DaLmt(1),
        x::RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_6GHZ => Slot::DaLmt(2),
        x::RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_RU_2GHZ => Slot::DaLmtRu(0),
        x::RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_RU_5GHZ => Slot::DaLmtRu(1),
        x::RTW89_FW_ELEMENT_ID_TXPWR_DA_LMT_RU_6GHZ => Slot::DaLmtRu(2),
        x::RTW89_FW_ELEMENT_ID_TX_SHAPE_LMT => Slot::TxShape,
        x::RTW89_FW_ELEMENT_ID_TX_SHAPE_LMT_RU => Slot::TxShapeRu,
        _ => return None,
    })
}

/// `rtwdev->rfe_parms` plus `rtwdev->byr` and the regulatory map: the TX
/// power data Linux uses. `builtin()` is `rtw89_8852c_dflt_parms` (the 8852C
/// has no `rfe_parms_conf`, so every RFE type gets it) with
/// `rtw89_regd_map`; `with_firmware` is that after
/// `rtw89_load_rfe_data_from_fw` and the REGD element, as Linux has it once
/// the firmware file is read. A table the firmware does not carry stays the
/// built-in one.
#[derive(Clone, Copy, Debug)]
pub struct Rfe<'a> {
    /// `rtwdev->byr[band][bw 0]` (OFDMA 0), loaded from the by-rate table.
    pub byr: [Byrate; 3],
    pub byrate: Option<Conf<'a>>,
    /// Per band (2.4, 5, 6 GHz); `None` is the built-in table.
    pub lmt: [Option<Conf<'a>>; 3],
    pub lmt_ru: [Option<Conf<'a>>; 3],
    /// The antenna-gain (DA) tables: parsed, never read (see `has_da`).
    pub da_lmt: [Option<Conf<'a>>; 3],
    pub da_lmt_ru: [Option<Conf<'a>>; 3],
    /// `tx_shape.lmt` (v1, with a 6 GHz power-type index); `None` is the
    /// built-in `lmt_v0`.
    pub tx_shape_lmt: Option<Conf<'a>>,
    /// `tx_shape.lmt_ru`: Linux keeps it and reads it nowhere for this chip.
    pub tx_shape_lmt_ru: Option<Conf<'a>>,
    /// `elm_info->regd` (the REGD element); `None` is `rtw89_regd_map`.
    pub regd: Option<Conf<'a>>,
    /// The TX power tracking tables `_tssi_set_tmeter_tbl` reads:
    /// `elm_info->txpwr_trk` (the TXPWR_TRK element) or `rtw89_8852c_trk_cfg`.
    pub trk: crate::tssi::TrkCfg<'a>,
    /// Linux refused the file's TXPWR_TRK element: it then fails
    /// `rtw89_fw_recognize_elements` and the probe. The caller should do
    /// the same; `trk` holds the compiled-in tables meanwhile.
    pub trk_error: Option<crate::tssi::TrkError>,
}

impl Rfe<'static> {
    pub fn builtin() -> Self {
        Self { byr: BUILTIN_BYRATE, byrate: None, lmt: [None; 3], lmt_ru: [None; 3], da_lmt: [None; 3],
            da_lmt_ru: [None; 3], tx_shape_lmt: None, tx_shape_lmt_ru: None, regd: None,
            trk: crate::tssi::TrkCfg::builtin(), trk_error: None }
    }
}

impl<'a> Rfe<'a> {
    /// rtw89_fw_recognize_txpwr_from_elm and rtw89_recognize_regd_from_elm
    /// over the file's elements, then rtw89_load_rfe_data_from_fw and the
    /// by-rate load. A TX power element for another chip variant (`aid` not
    /// 0 and not `chip_aid`) is skipped; one for `rfe_type` (the efuse's) is
    /// taken, the last one winning; one for the default RFE type 0 is taken
    /// while the slot is empty or holds RFE type 0. A REGD element with more
    /// than 255 entries is skipped; otherwise the last one wins.
    pub fn with_firmware(container: &crate::fw::Container<'a>, rfe_type: u8, chip_aid: u16) -> Self {
        let mut me: Rfe<'a> = Rfe::builtin();
        for e in container.elements() {
            if e.id == x::RTW89_FW_ELEMENT_ID_REGD {
                let Some(c) = Conf::parse(e.body) else { continue };
                if c.num_ents > RTW89_REGD_MAX_COUNTRY_NUM { continue; }
                // Linux fails (-EINVAL) when it could not copy every entry;
                // it reads on past the element, so that never happens there.
                // An element that does not hold them all is skipped here.
                if !c.whole() && c.num_ents != 0 { continue; }
                me.regd = Some(c);
                continue;
            }
            let Some(slot) = slot_of(e.id) else { continue };
            if e.aid != 0 && e.aid != chip_aid { continue; }
            let Some(c) = Conf::parse(e.body) else { continue };
            let dst = match slot {
                Slot::Byrate => &mut me.byrate,
                Slot::Lmt(b) => &mut me.lmt[b],
                Slot::LmtRu(b) => &mut me.lmt_ru[b],
                Slot::DaLmt(b) => &mut me.da_lmt[b],
                Slot::DaLmtRu(b) => &mut me.da_lmt_ru[b],
                Slot::TxShape => &mut me.tx_shape_lmt,
                Slot::TxShapeRu => &mut me.tx_shape_lmt_ru,
            };
            let take = c.rfe_type == rfe_type
                || (c.rfe_type == x::RTW89_TXPWR_CONF_DFLT_RFE_TYPE
                    && dst.is_none_or(|d| d.rfe_type == x::RTW89_TXPWR_CONF_DFLT_RFE_TYPE));
            if take { *dst = Some(c); }
        }
        if let Some(c) = &me.byrate { me.byr = load_byrate_fw(c); }
        match crate::tssi::TrkCfg::from_firmware(container, chip_aid) {
            Ok(Some(trk)) => me.trk = trk,
            Ok(None) => {}
            Err(e) => me.trk_error = Some(e),
        }
        me
    }

    /// rtw89_fw_has_da_txpwr_table (the 8852C has all three bands). Even
    /// when true, `rtw89_can_apply_ant_gain` needs an ACPI antenna-gain
    /// table (`ant_gain->regd_enabled`), which this driver never has.
    pub fn has_da(&self) -> bool {
        (0..3).all(|b| self.da_lmt[b].is_some() && self.da_lmt_ru[b].is_some())
    }

    /// Entries in the regulatory map (`regulatory->ctrl.nr`).
    pub fn regd_count(&self) -> usize {
        match &self.regd { Some(c) => c.num_ents as usize, None => t::RTW89_REGD_MAP.len() }
    }

    /// `regulatory->ctrl.map[i]`.
    pub fn regd_at(&self, i: usize) -> Option<Regd> {
        match &self.regd {
            Some(c) => c.chunks().nth(i).map(Regd::from_fw_entry),
            None => t::RTW89_REGD_MAP.get(i).map(Regd::of),
        }
    }

    /// rtw89_regd_find_reg_by_name: the first map entry with these two
    /// bytes (compared as bytes, as Linux's memcmp); `None` is Linux's
    /// answer `&rtw89_ww_regd`.
    pub fn find_regd(&self, alpha2: [u8; 2]) -> Option<Regd> {
        match &self.regd {
            Some(c) => c.chunks().map(Regd::from_fw_entry).find(|r| r.alpha2 == alpha2),
            None => t::RTW89_REGD_MAP.iter().find(|e| e.0 == alpha2).map(Regd::of),
        }
    }
}

/// RTW89_REGD_MAX_COUNTRY_NUM (U8_MAX).
pub const RTW89_REGD_MAX_COUNTRY_NUM: u32 = 255;

// ---- regulatory (regd.c, core.h) ----

/// One entry of Linux's regulatory map (`struct rtw89_regd`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Regd {
    pub alpha2: [u8; 2],
    /// The TX power regulation per band (2.4, 5, 6 GHz), `enum
    /// rtw89_regulation_type`.
    pub txpwr_regd: [u8; 3],
    /// `func_bitmap` (bit 0 RTW89_REGD_FUNC_TAS, bit 1 RTW89_REGD_FUNC_DAG).
    pub func_bitmap: u8,
}

impl Regd {
    const fn of(e: &([u8; 2], [u8; 3], u8)) -> Self { Self { alpha2: e.0, txpwr_regd: e.1, func_bitmap: e.2 } }

    /// rtw89_regd_entcpy: `struct rtw89_fw_regd_entry` (alpha2_0, alpha2_1,
    /// rule_2ghz, rule_5ghz, rule_6ghz, fmap le32), missing bytes defaulting
    /// to RTW89_NA rules and fmap 0; a rule past the known ones is RTW89_NA.
    fn from_fw_entry(c: &[u8]) -> Self {
        let mut e = [0, 0, t::RTW89_NA, t::RTW89_NA, t::RTW89_NA, 0, 0, 0, 0];
        let k = c.len().min(e.len());
        e[..k].copy_from_slice(&c[..k]);
        let rule = |r: u8| if (r as usize) < t::RTW89_REGD_NUM { r } else { t::RTW89_NA };
        let fmap = u32::from_le_bytes([e[5], e[6], e[7], e[8]]);
        Self { alpha2: [e[0], e[1]], txpwr_regd: [rule(e[2]), rule(e[3]), rule(e[4])],
            func_bitmap: (fmap & ((1 << t::NUM_OF_RTW89_REGD_FUNC) - 1)) as u8 }
    }

    /// `rtw89_ww_regd`: "00", worldwide on every band. Linux holds this
    /// before it is told a country (the regulatory core's first
    /// notification is the world domain "00", which no map lists) and for
    /// any country its map does not list.
    pub const fn ww() -> Self { Self::of(&t::RTW89_WW_REGD) }
}

/// `rtwdev->regulatory` as TX power reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Regulatory {
    pub regd: Regd,
    /// `rtw89_regd_is_ww(regulatory.regd)`: the worldwide entry, not a map
    /// entry (Linux compares the pointer).
    pub ww: bool,
    /// The efuse carries a country (`regulatory.programmed`): later
    /// country changes are ignored, as `rtw89_regd_notifier` does.
    pub programmed: bool,
    /// `txpwr_uk_follow_etsi`: `rtw89_regd_setup_reg_rules` sets it on PCIe
    /// and only an ACPI DSM can clear it. No ACPI here: it stays true.
    pub txpwr_uk_follow_etsi: bool,
    /// `reg_6ghz_power` (`RTW89_REG_6GHZ_POWER_*`): `rtw89_regd_setup`
    /// starts at `RTW89_REG_6GHZ_POWER_DFLT` (VLP); `rtw89_reg_6ghz_recalc`
    /// changes it from the AP's power type when a 6 GHz link is up.
    pub reg_6ghz_power: u8,
    /// `reg_6ghz_tpe`: the AP's transmit power envelope constraint in dBm,
    /// when valid (`rtw89_reg_6ghz_tpe_recalc`, standard power only).
    pub reg_6ghz_tpe: Option<i8>,
}

impl Regulatory {
    /// Linux before any country is known: `rtw89_ww_regd`, VLP, no TPE.
    pub const fn world() -> Self {
        Self { regd: Regd::ww(), ww: true, programmed: false, txpwr_uk_follow_etsi: true,
            reg_6ghz_power: t::RTW89_REG_6GHZ_POWER_DFLT, reg_6ghz_tpe: None }
    }

    /// rtw89_regd_setup then rtw89_regd_init_hint: the efuse country code
    /// (`efuse::Info::country_code`) wins when the map (`rfe`'s) knows it.
    pub fn new(efuse_country: [u8; 2], rfe: &Rfe) -> Self {
        let mut me = Self::world();
        if let Some(chip) = rfe.find_regd(efuse_country) {
            me.regd = chip;
            me.ww = false;
            me.programmed = true;
        }
        me
    }

    /// rtw89_regd_notifier_apply: a country from the system (`alpha2`, e.g.
    /// b"DE"; "00" or one the map does not list is worldwide). Ignored when
    /// the efuse programmed one; returns whether it was taken. Linux then
    /// runs `rtw89_core_set_chip_txpwr` (`SetTxpwr`) on the current channel.
    pub fn set_country(&mut self, alpha2: [u8; 2], rfe: &Rfe) -> bool {
        if self.programmed { return false; }
        match rfe.find_regd(alpha2) {
            Some(r) => { self.regd = r; self.ww = false; }
            None => { self.regd = Regd::ww(); self.ww = true; }
        }
        true
    }

    /// rtw89_regd_get.
    pub fn regd_get(&self, band: Band) -> u8 {
        let r = self.regd.txpwr_regd[band as usize];
        if self.txpwr_uk_follow_etsi && r == t::RTW89_UK { t::RTW89_ETSI } else { r }
    }

    /// rtw89_phy_get_tpe_constraint (MAC units).
    pub fn tpe_constraint(&self, band: Band) -> i8 {
        let cstr = match (band, self.reg_6ghz_tpe) {
            (Band::G6, Some(c)) => dbm_without_tolerance(c),
            _ => i8::MAX,
        };
        dbm_to_mac(cstr)
    }
}

// ---- by-rate (rtw89_phy_load_txpwr_byrate, rtw89_fw_load_txpwr_byrate) ----

/// `struct rtw89_txpwr_byrate` at OFDMA index 0 (the only one
/// `rtw89_phy_set_txpwr_byrate_ax` reads).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Byrate {
    pub cck: [i8; x::RTW89_RATE_CCK_NUM],
    pub ofdm: [i8; x::RTW89_RATE_OFDM_NUM],
    pub mcs: [[i8; x::__RTW89_RATE_MCS_NUM]; t::RTW89_NSS_NUM],
    pub hedcm: [[i8; x::RTW89_RATE_HEDCM_NUM]; t::RTW89_NSS_HEDCM_NUM],
    pub offset: [i8; t::__RTW89_RATE_OFFSET_NUM],
}

const BYRATE_ZERO: Byrate = Byrate { cck: [0; 4], ofdm: [0; 8], mcs: [[0; 16]; 4], hedcm: [[0; 4]; 2], offset: [0; 8] };

/// rtw89_phy_raw_byr_seek then the store.
const fn byr_store(b: &mut Byrate, rs: u8, nss: usize, idx: usize, v: i8) {
    match rs {
        RTW89_RS_CCK => b.cck[idx] = v,
        RTW89_RS_OFDM => b.ofdm[idx] = v,
        RTW89_RS_MCS => b.mcs[nss][idx] = v,
        RTW89_RS_HEDCM => b.hedcm[nss][idx] = v,
        _ => b.offset[idx] = v,
    }
}

const fn load_byrate_builtin() -> [Byrate; 3] {
    let mut b = [BYRATE_ZERO; 3];
    let mut i = 0;
    while i < t::TXPWR_BYRATE.len() {
        let (band, nss, rs, shf, len, data) = t::TXPWR_BYRATE[i];
        assert!(rs <= RTW89_RS_OFFSET, "byrate: unknown rate section");
        let mut k = 0;
        while k < len as usize {
            byr_store(&mut b[band as usize], rs, nss as usize, shf as usize + k, (data >> (8 * k)) as u8 as i8);
            k += 1;
        }
        i += 1;
    }
    b
}

/// `rtwdev->byr[band][0]` after `rtw89_phy_load_txpwr_byrate` with
/// `rtw89_8852c_byr_table`.
pub static BUILTIN_BYRATE: [Byrate; 3] = load_byrate_builtin();

/// rtw89_fw_load_txpwr_byrate: `struct rtw89_fw_txpwr_byrate_entry` (band,
/// nss, rs, shf, len, data le32, bw, ofdma), checked as
/// `fw_txpwr_byrate_entry_valid`. Entries for another bandwidth or OFDMA
/// index fill parts of `rtwdev->byr` the 8852C never reads; they are left
/// out.
fn load_byrate_fw(c: &Conf) -> [Byrate; 3] {
    let mut b = [BYRATE_ZERO; 3];
    c.for_each::<11>(|e| {
        let (band, nss, rs, shf, len) = (e[0] as usize, e[1] as usize, e[2], e[3] as usize, e[4] as usize);
        let data = u32::from_le_bytes([e[5], e[6], e[7], e[8]]);
        let (bw, ofdma) = (e[9] as usize, e[10] as usize);
        if band >= t::RTW89_BAND_NUM || bw >= t::RTW89_BYR_BW_NUM { return; }
        let ok = match rs {
            RTW89_RS_CCK => shf + len <= x::RTW89_RATE_CCK_NUM,
            RTW89_RS_OFDM => shf + len <= x::RTW89_RATE_OFDM_NUM,
            RTW89_RS_MCS => shf + len <= x::__RTW89_RATE_MCS_NUM && nss < t::RTW89_NSS_NUM && ofdma < t::RTW89_OFDMA_NUM,
            RTW89_RS_HEDCM => shf + len <= x::RTW89_RATE_HEDCM_NUM && nss < t::RTW89_NSS_HEDCM_NUM && ofdma < t::RTW89_OFDMA_NUM,
            RTW89_RS_OFFSET => shf + len <= t::__RTW89_RATE_OFFSET_NUM,
            _ => false,
        };
        if !ok || bw != 0 { return; }
        // The seek uses the OFDMA index for MCS and HE DCM only.
        if matches!(rs, RTW89_RS_MCS | RTW89_RS_HEDCM) && ofdma != 0 { return; }
        for k in 0..len {
            // Linux shifts `data` right by 8 per byte: past 4 bytes it is 0.
            let v = if k < 4 { (data >> (8 * k)) as u8 as i8 } else { 0 };
            byr_store(&mut b[band], rs, nss, shf + k, v);
        }
    });
    b
}

/// rtw89_phy_read_txpwr_byrate(band, bw 0, {rs, nss, idx}) in MAC units
/// (CCK always reads the 2.4 GHz entry).
pub fn read_byrate(byr: &[Byrate; 3], band: Band, rs: u8, nss: usize, idx: usize) -> i8 {
    let b = &byr[if rs == RTW89_RS_CCK { 0 } else { band as usize }];
    rf_to_mac(match rs {
        RTW89_RS_CCK => b.cck[idx],
        RTW89_RS_OFDM => b.ofdm[idx],
        RTW89_RS_MCS => b.mcs[nss][idx],
        RTW89_RS_HEDCM => b.hedcm[nss][idx],
        _ => b.offset[idx],
    })
}

const fn word(v: [i8; 4]) -> u32 {
    (v[0] as u8 as u32) | (v[1] as u8 as u32) << 8 | (v[2] as u8 as u32) << 16 | (v[3] as u8 as u32) << 24
}

/// rtw89_phy_set_txpwr_byrate_ax: the words, in write order from
/// `R_AX_PWR_BY_RATE`.
pub fn byrate_words(byr: &[Byrate; 3], band: Band) -> [u32; BYRATE_WORDS] {
    let mut out = [0; BYRATE_WORDS];
    let mut n = 0;
    for nss in 0..RF_PATH_NUM {
        for (i, rs) in [RTW89_RS_CCK, RTW89_RS_OFDM, RTW89_RS_MCS, RTW89_RS_HEDCM].into_iter().enumerate() {
            if nss >= RS_NSS_NUM[i] { continue; }
            let mut v = [0i8; 4];
            for idx in 0..RS_IDX_NUM[i] {
                v[idx % 4] = read_byrate(byr, band, rs, nss as usize, idx);
                if (idx + 1) % 4 != 0 { continue; }
                out[n] = word(v);
                n += 1;
            }
        }
    }
    out
}

/// rtw89_phy_set_txpwr_offset_ax: the 20-bit field of
/// `R_AX_PWR_RATE_OFST_CTRL`.
pub fn offset_field(byr: &[Byrate; 3], band: Band) -> u32 {
    let mut val = 0;
    for idx in 0..RTW89_RATE_OFFSET_NUM_AX {
        val |= (read_byrate(byr, band, RTW89_RS_OFFSET, 0, idx) as u8 as u32 & 0xf) << (4 * idx);
    }
    val
}

// ---- limits (rtw89_phy_read_txpwr_limit, _limit_ru) ----

/// rtw89_channel_to_idx (rtw89_channel_6g_to_idx on 6 GHz); an unknown
/// channel is index 0, as Linux returns after its warning.
pub const fn channel_to_idx(band: Band, ch: u8) -> u8 {
    if matches!(band, Band::G6) {
        match ch {
            1..=29 => (ch - 1) / 2,
            33..=61 => (ch - 3) / 2,
            65..=93 => (ch - 5) / 2,
            97..=125 => (ch - 7) / 2,
            129..=157 => (ch - 9) / 2,
            161..=189 => (ch - 11) / 2,
            193..=221 => (ch - 13) / 2,
            225..=253 => (ch - 15) / 2,
            _ => 0,
        }
    } else {
        match ch {
            1..=14 => ch - 1,
            36..=64 => (ch - 36) / 2,
            100..=144 => (ch - 100) / 2 + 15,
            149..=177 => (ch - 149) / 2 + 38,
            _ => 0,
        }
    }
}

/// One value of a generated table: the row with flat index `row`, at
/// `ch_idx`; 0 when Linux initialises no element of that row.
fn cell<const N: usize>(rows: &[u16], vals: &[[i8; N]], row: usize, ch_idx: usize) -> i8 {
    match rows.binary_search(&(row as u16)) {
        Ok(i) if ch_idx < N => vals[i][ch_idx],
        _ => 0,
    }
}

const REGD: usize = t::RTW89_REGD_NUM;
const REG6: usize = t::NUM_OF_RTW89_REG_6GHZ_POWER;

/// `(*rule_*->lmt)[bw][ntx][rs][bf][regd]([reg6])[ch_idx]` of
/// `rtw89_8852c_dflt_parms`.
pub fn builtin_limit(band: Band, bw: u8, ntx: u8, rs: u8, bf: u8, regd: u8, reg6: u8, ch_idx: u8) -> i8 {
    let base = (((bw as usize * t::RTW89_NTX_NUM + ntx as usize) * t::RTW89_RS_LMT_NUM + rs as usize) * t::RTW89_BF_NUM
        + bf as usize) * REGD + regd as usize;
    let c = ch_idx as usize;
    match band {
        Band::G2 => cell(&t::TXPWR_LMT_2G_ROWS, &t::TXPWR_LMT_2G, base, c),
        Band::G5 => cell(&t::TXPWR_LMT_5G_ROWS, &t::TXPWR_LMT_5G, base, c),
        Band::G6 => cell(&t::TXPWR_LMT_6G_ROWS, &t::TXPWR_LMT_6G, base * REG6 + reg6 as usize, c),
    }
}

/// `(*rule_*->lmt_ru)[ru][ntx][regd]([reg6])[ch_idx]`.
pub fn builtin_limit_ru(band: Band, ru: u8, ntx: u8, regd: u8, reg6: u8, ch_idx: u8) -> i8 {
    let base = (ru as usize * t::RTW89_NTX_NUM + ntx as usize) * REGD + regd as usize;
    let c = ch_idx as usize;
    match band {
        Band::G2 => cell(&t::TXPWR_LMT_RU_2G_ROWS, &t::TXPWR_LMT_RU_2G, base, c),
        Band::G5 => cell(&t::TXPWR_LMT_RU_5G_ROWS, &t::TXPWR_LMT_RU_5G, base, c),
        Band::G6 => cell(&t::TXPWR_LMT_RU_6G_ROWS, &t::TXPWR_LMT_RU_6G, base * REG6 + reg6 as usize, c),
    }
}

/// One firmware limit entry (`rtw89_fw_txpwr_lmt_{2,5,6}ghz_entry`, or with
/// `ru`, `rtw89_fw_txpwr_lmt_ru_*_entry`: `a` is `bw` or `ru`; `rs` and
/// `bf` are 0 for RU entries, `reg6` 0 off 6 GHz).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LmtEntry {
    pub a: u8,
    pub nt: u8,
    pub rs: u8,
    pub bf: u8,
    pub regd: u8,
    pub reg6: u8,
    pub ch_idx: u8,
    pub v: i8,
}

const fn bw_num(band: Band) -> usize {
    match band { Band::G2 => t::RTW89_2G_BW_NUM, Band::G5 => t::RTW89_5G_BW_NUM, Band::G6 => t::RTW89_6G_BW_NUM }
}

const fn ch_num(band: Band) -> usize {
    match band { Band::G2 => t::RTW89_2G_CH_NUM, Band::G5 => t::RTW89_5G_CH_NUM, Band::G6 => t::RTW89_6G_CH_NUM }
}

/// fw_txpwr_lmt_*_entry_valid / fw_txpwr_lmt_ru_*_entry_valid.
pub fn lmt_entry_valid(e: &LmtEntry, band: Band, ru: bool) -> bool {
    let a_ok = if ru { (e.a as usize) < t::RTW89_RU_NUM } else { (e.a as usize) < bw_num(band) };
    a_ok && (e.nt as usize) < t::RTW89_NTX_NUM
        && (ru || ((e.rs as usize) < t::RTW89_RS_LMT_NUM && (e.bf as usize) < t::RTW89_BF_NUM))
        && (e.regd as usize) < REGD
        && (band != Band::G6 || (e.reg6 as usize) < REG6)
        && (e.ch_idx as usize) < ch_num(band)
}

/// The valid entries of a firmware limit element, in file order (Linux
/// stores each into its table, so a later entry overwrites an earlier one).
pub fn for_each_lmt(c: &Conf, band: Band, ru: bool, mut f: impl FnMut(LmtEntry)) {
    let mut g = |e: LmtEntry| if lmt_entry_valid(&e, band, ru) { f(e) };
    match (band, ru) {
        (Band::G6, false) => c.for_each::<8>(|e| g(LmtEntry { a: e[0], nt: e[1], rs: e[2], bf: e[3], regd: e[4],
            reg6: e[5], ch_idx: e[6], v: e[7] as i8 })),
        (_, false) => c.for_each::<7>(|e| g(LmtEntry { a: e[0], nt: e[1], rs: e[2], bf: e[3], regd: e[4], reg6: 0,
            ch_idx: e[5], v: e[6] as i8 })),
        (Band::G6, true) => c.for_each::<6>(|e| g(LmtEntry { a: e[0], nt: e[1], rs: 0, bf: 0, regd: e[2], reg6: e[3],
            ch_idx: e[4], v: e[5] as i8 })),
        (_, true) => c.for_each::<5>(|e| g(LmtEntry { a: e[0], nt: e[1], rs: 0, bf: 0, regd: e[2], reg6: 0,
            ch_idx: e[3], v: e[4] as i8 })),
    }
}

/// Distinct table reads one page needs at most (160 MHz: 18 limit keys;
/// RU: 3 sizes x 8 channels).
const MAX_KEYS: usize = 24;

/// The raw table values a set of reads needs, gathered before the reads so
/// that a firmware table is walked once per page, not once per read. Key
/// `(a, rs, ch_idx)` (`a` = bw or ru); per key, per TX count and BF, the
/// value at the current regulation and at the worldwide one.
struct Cells {
    keys: [(u8, u8, u8); MAX_KEYS],
    n: usize,
    v: [[[[i8; 2]; 2]; 2]; MAX_KEYS],
}

impl Cells {
    const fn new() -> Self { Self { keys: [(0, 0, 0); MAX_KEYS], n: 0, v: [[[[0; 2]; 2]; 2]; MAX_KEYS] } }

    fn find(&self, k: (u8, u8, u8)) -> Option<usize> { self.keys[..self.n].iter().position(|q| *q == k) }

    fn add(&mut self, k: (u8, u8, u8)) {
        if self.find(k).is_some() { return; }
        assert!(self.n < MAX_KEYS, "txpwr: too many limit reads for one page");
        self.keys[self.n] = k;
        self.n += 1;
    }

    /// Fill from the limit table (`ru` false) or RU limit table of `band`.
    fn fetch(&mut self, rfe: &Rfe, reg: &Regulatory, band: Band, ru: bool) {
        let regd = reg.regd_get(band);
        let reg6 = reg.reg_6ghz_power;
        let conf = if ru { &rfe.lmt_ru[band as usize] } else { &rfe.lmt[band as usize] };
        match conf {
            None => {
                for q in 0..self.n {
                    let (a, rs, ch_idx) = self.keys[q];
                    for nt in 0..2u8 {
                        for bf in 0..2u8 {
                            let at = |r: u8, p: u8| if ru { builtin_limit_ru(band, a, nt, r, p, ch_idx) }
                                else { builtin_limit(band, a, nt, rs, bf, r, p, ch_idx) };
                            self.v[q][nt as usize][bf as usize] = [at(regd, reg6), at(t::RTW89_WW, t::RTW89_REG_6GHZ_POWER_DFLT)];
                        }
                    }
                }
            }
            Some(c) => {
                let g6 = band == Band::G6;
                for_each_lmt(c, band, ru, |e| {
                    let Some(q) = self.find((e.a, e.rs, e.ch_idx)) else { return };
                    let cell = &mut self.v[q][e.nt as usize][e.bf as usize];
                    if e.regd == regd && (!g6 || e.reg6 == reg6) { cell[0] = e.v; }
                    if e.regd == t::RTW89_WW && (!g6 || e.reg6 == t::RTW89_REG_6GHZ_POWER_DFLT) { cell[1] = e.v; }
                });
            }
        }
    }

    /// The read's answer: the current regulation's value, the worldwide
    /// one when that is 0, then `finish`. A key never added (a bandwidth
    /// the band does not have) reads 0, as Linux's early return.
    fn get(&self, reg: &Regulatory, band: Band, k: (u8, u8, u8), nt: u8, bf: u8) -> i8 {
        let Some(q) = self.find(k) else { return 0 };
        let [own, ww] = self.v[q][nt as usize][bf as usize];
        finish(reg, band, if own != 0 { own } else { ww })
    }
}

/// The last step of both reads: no antenna gain (`da_lmt` = S8_MAX, offset
/// 0), MAC units, then the minimum with the SAR answer (none:
/// `RTW89_SAR_TXPWR_MAC_MAX`) and the TPE constraint.
fn finish(reg: &Regulatory, band: Band, lmt: i8) -> i8 {
    rf_to_mac(lmt).min(RTW89_SAR_TXPWR_MAC_MAX).min(reg.tpe_constraint(band))
}

/// rtw89_phy_read_txpwr_limit: a regulation value of 0 falls back to the
/// worldwide one (on 6 GHz worldwide at the default power type).
pub fn read_limit(rfe: &Rfe, reg: &Regulatory, band: Band, bw: u8, ntx: u8, rs: u8, bf: u8, ch: u8) -> i8 {
    if bw as usize >= bw_num(band) { return 0; }
    let k = (bw, rs, channel_to_idx(band, ch));
    let mut c = Cells::new();
    c.add(k);
    c.fetch(rfe, reg, band, false);
    c.get(reg, band, k, ntx, bf)
}

/// rtw89_phy_read_txpwr_limit_ru.
pub fn read_limit_ru(rfe: &Rfe, reg: &Regulatory, band: Band, ru: u8, ntx: u8, ch: u8) -> i8 {
    let k = (ru, 0, channel_to_idx(band, ch));
    let mut c = Cells::new();
    c.add(k);
    c.fetch(rfe, reg, band, true);
    c.get(reg, band, k, ntx, 0)
}

const BW20: u8 = 0;
const BW40: u8 = 1;
const BW80: u8 = 2;
const BW160: u8 = 3;

/// One field of `struct rtw89_txpwr_limit_ax`: [non-BF, BF] at byte `at`,
/// read at `ch`, or the minimum of the reads at `ch` and `ch2`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub at: u8,
    pub bw: u8,
    pub rs: u8,
    pub ch: u8,
    pub ch2: Option<u8>,
}

/// Byte offsets of `struct rtw89_txpwr_limit_ax`'s fields.
const CCK20: u8 = 0;
const CCK40: u8 = 2;
const OFDM: u8 = 4;
const MCS20: u8 = 6;
const MCS40: u8 = 22;
const MCS80: u8 = 30;
const MCS160: u8 = 34;
const P0P5: u8 = 36;
const P2P5: u8 = 38;

/// rtw89_phy_fill_txpwr_limit_{20,40,80,160}m_ax: which read fills which
/// field. Returns the fields and their count.
pub fn limit_fields(ch: &Chan) -> ([Field; 18], usize) {
    let mut f = [Field { at: 0, bw: 0, rs: 0, ch: 0, ch2: None }; 18];
    let mut n = 0;
    let c = ch.channel;
    let at = |o: i16| (c as i16 + o) as u8;
    let mut push = |at: u8, bw: u8, rs: u8, ch: u8, ch2: Option<u8>| { f[n] = Field { at, bw, rs, ch, ch2 }; n += 1; };
    match ch.bw {
        Bw::B20 => {
            push(CCK20, BW20, RTW89_RS_CCK, c, None);
            push(CCK40, BW40, RTW89_RS_CCK, c, None);
            push(OFDM, BW20, RTW89_RS_OFDM, c, None);
            push(MCS20, BW20, RTW89_RS_MCS, c, None);
        }
        Bw::B40 => {
            push(CCK20, BW20, RTW89_RS_CCK, at(-2), None);
            push(CCK40, BW40, RTW89_RS_CCK, c, None);
            push(OFDM, BW20, RTW89_RS_OFDM, ch.primary_channel, None);
            push(MCS20, BW20, RTW89_RS_MCS, at(-2), None);
            push(MCS20 + 2, BW20, RTW89_RS_MCS, at(2), None);
            push(MCS40, BW40, RTW89_RS_MCS, c, None);
        }
        Bw::B80 => {
            push(OFDM, BW20, RTW89_RS_OFDM, ch.primary_channel, None);
            for (i, o) in [-6i16, -2, 2, 6].into_iter().enumerate() { push(MCS20 + 2 * i as u8, BW20, RTW89_RS_MCS, at(o), None); }
            push(MCS40, BW40, RTW89_RS_MCS, at(-4), None);
            push(MCS40 + 2, BW40, RTW89_RS_MCS, at(4), None);
            push(MCS80, BW80, RTW89_RS_MCS, c, None);
            push(P0P5, BW40, RTW89_RS_MCS, at(-4), Some(at(4)));
        }
        Bw::B160 => {
            push(OFDM, BW20, RTW89_RS_OFDM, ch.primary_channel, None);
            for (i, o) in [-14i16, -10, -6, -2, 2, 6, 10, 14].into_iter().enumerate() {
                push(MCS20 + 2 * i as u8, BW20, RTW89_RS_MCS, at(o), None);
            }
            for (i, o) in [-12i16, -4, 4, 12].into_iter().enumerate() { push(MCS40 + 2 * i as u8, BW40, RTW89_RS_MCS, at(o), None); }
            push(MCS80, BW80, RTW89_RS_MCS, at(-8), None);
            push(MCS80 + 2, BW80, RTW89_RS_MCS, at(8), None);
            push(MCS160, BW160, RTW89_RS_MCS, c, None);
            push(P0P5, BW40, RTW89_RS_MCS, at(-4), Some(at(4)));
            push(P2P5, BW40, RTW89_RS_MCS, at(-8), Some(at(8)));
        }
    }
    (f, n)
}

/// rtw89_phy_fill_txpwr_limit_ax for both TX counts: `struct
/// rtw89_txpwr_limit_ax` as its bytes (cck_20m, cck_40m, ofdm, mcs_20m[8],
/// mcs_40m[4], mcs_80m[2], mcs_160m, mcs_40m_0p5, mcs_40m_2p5; each
/// [non-BF, BF]), [1TX, 2TX].
pub fn limit_pages(rfe: &Rfe, reg: &Regulatory, ch: &Chan) -> [[i8; x::RTW89_TXPWR_LMT_PAGE_SIZE_AX]; 2] {
    let band = ch.band;
    let (fields, n) = limit_fields(ch);
    let key = |bw: u8, rs: u8, c: u8| (bw, rs, channel_to_idx(band, c));
    let mut cells = Cells::new();
    for f in &fields[..n] {
        if f.bw as usize >= bw_num(band) { continue; }
        cells.add(key(f.bw, f.rs, f.ch));
        if let Some(c2) = f.ch2 { cells.add(key(f.bw, f.rs, c2)); }
    }
    cells.fetch(rfe, reg, band, false);
    let mut pages = [[0i8; x::RTW89_TXPWR_LMT_PAGE_SIZE_AX]; 2];
    for (nt, p) in pages.iter_mut().enumerate() {
        for f in &fields[..n] {
            for bf in 0..2u8 {
                let mut v = cells.get(reg, band, key(f.bw, f.rs, f.ch), nt as u8, bf);
                if let Some(c2) = f.ch2 { v = v.min(cells.get(reg, band, key(f.bw, f.rs, c2), nt as u8, bf)); }
                p[f.at as usize + bf as usize] = v;
            }
        }
    }
    pages
}

/// rtw89_phy_fill_txpwr_limit_ru_ax for both TX counts: `struct
/// rtw89_txpwr_limit_ru_ax` (ru26[8], ru52[8], ru106[8]), [1TX, 2TX].
pub fn limit_ru_pages(rfe: &Rfe, reg: &Regulatory, ch: &Chan) -> [[i8; x::RTW89_TXPWR_LMT_RU_PAGE_SIZE_AX]; 2] {
    let band = ch.band;
    let offsets: &[i16] = match ch.bw {
        Bw::B20 => &[0],
        Bw::B40 => &[-2, 2],
        Bw::B80 => &[-6, -2, 2, 6],
        Bw::B160 => &[-14, -10, -6, -2, 2, 6, 10, 14],
    };
    let key = |ru: u8, o: i16| (ru, 0, channel_to_idx(band, (ch.channel as i16 + o) as u8));
    let rus = [RTW89_RU26, RTW89_RU52, RTW89_RU106];
    let mut cells = Cells::new();
    for o in offsets { for ru in rus { cells.add(key(ru, *o)); } }
    cells.fetch(rfe, reg, band, true);
    // Linux fills per section ru26, ru52, ru106 (160 MHz) or per RU size
    // (narrower); the reads have no side effect, so only where the values
    // land matters.
    let mut pages = [[0i8; x::RTW89_TXPWR_LMT_RU_PAGE_SIZE_AX]; 2];
    for (nt, p) in pages.iter_mut().enumerate() {
        for (i, o) in offsets.iter().enumerate() {
            for (k, ru) in rus.into_iter().enumerate() {
                p[k * x::RTW89_RU_SEC_NUM_AX + i] = cells.get(reg, band, key(ru, *o), nt as u8, 0);
            }
        }
    }
    pages
}

/// The page bytes as Linux writes them: 4 per word, byte 0 lowest.
pub fn page_words<const N: usize, const W: usize>(p: &[i8; N]) -> [u32; W] {
    let mut out = [0u32; W];
    for (i, w) in out.iter_mut().enumerate() { *w = word([p[4 * i], p[4 * i + 1], p[4 * i + 2], p[4 * i + 3]]); }
    out
}

// ---- TX shape (rtw89_get_tx_shape_idx, rtw8852c_set_tx_shape) ----

/// rtw89_get_tx_shape_idx: the firmware's v1 table
/// (`(*lmt)[band][rs][regd][reg6]`, the power type only on 6 GHz; entries
/// `rtw89_fw_tx_shape_lmt_entry` band, rs, regd, v, reg6_pwr, unset ones 0)
/// when the file has one, else the built-in v0 `(*lmt_v0)[band][rs][regd]`.
/// A section past OFDM reads OFDM.
pub fn tx_shape_idx(rfe: &Rfe, reg: &Regulatory, band: Band, rs: u8) -> u8 {
    let rs = if rs as usize >= t::RTW89_RS_TX_SHAPE_NUM { RTW89_RS_OFDM } else { rs };
    let regd = reg.regd_get(band);
    let Some(c) = &rfe.tx_shape_lmt else { return t::TX_SHAPE_LMT[band as usize][rs as usize][regd as usize] };
    let reg6 = if band == Band::G6 { reg.reg_6ghz_power } else { t::RTW89_REG_6GHZ_POWER_DFLT };
    let mut v = 0;
    c.for_each::<5>(|e| {
        let valid = (e[0] as usize) < t::RTW89_BAND_NUM && (e[1] as usize) < t::RTW89_RS_TX_SHAPE_NUM
            && (e[2] as usize) < REGD && (e[4] as usize) < REG6;
        if valid && e[0] == band as u8 && e[1] == rs && e[2] == regd && e[4] == reg6 { v = e[3]; }
    });
    v
}

/// rtw8852c_bb_set_tx_shape_dfir: param_flat, param_sharp, param_sharp_14
/// and the filter registers, mask 0xffffff.
pub const DFIR_FLAT: [u32; 8] = [0x003D23FF, 0x0029B354, 0x000FC1C8, 0x00FDB053, 0x00F86F9A, 0x00FAEF92, 0x00FE5FCC, 0x00FFDFF5];
pub const DFIR_SHARP: [u32; 8] = [0x003D83FF, 0x002C636A, 0x0013F204, 0x00008090, 0x00F87FB0, 0x00F99F83, 0x00FDBFBA, 0x00003FF5];
pub const DFIR_SHARP_14: [u32; 8] =
    [0x003B13FF, 0x001C42DE, 0x00FDB0AD, 0x00F60F6E, 0x00FD8F92, 0x0002D011, 0x0001C02C, 0x00FFF00A];
pub const DFIR_FILTER: [u32; 8] = [0x45BC, 0x45CC, 0x45D0, 0x45D4, 0x45D8, 0x45C0, 0x45C4, 0x45C8];
pub const DFIR_CFG_MASK: u32 = 0xffffff;

/// rtw89_tssi_bandedge_regs_flat / _level and rtw89_tssi_fastmode_regs_flat
/// / _level (phy.c).
pub const TSSI_BANDEDGE_REGS_FLAT: [(u32, u32); 15] = [
    (0xD91C, 0xff000000), (0xD920, 0xff), (0xD920, 0xff00), (0xD920, 0xff0000), (0xD920, 0xff000000),
    (0xD924, 0xff), (0xD924, 0xff00), (0xD914, 0xff000000), (0xD918, 0xff), (0xD918, 0xff00),
    (0xD918, 0xff0000), (0xD918, 0xff000000), (0xD91C, 0xff), (0xD91C, 0xff00), (0xD91C, 0xff0000),
];
pub const TSSI_BANDEDGE_REGS_LEVEL: [(u32, u32); 15] = [
    (0xD910, 0xff), (0xD910, 0xff00), (0xD910, 0xff0000), (0xD910, 0xff000000), (0xD914, 0xff),
    (0xD914, 0xff00), (0xD914, 0xff0000), (0xD908, 0xff), (0xD908, 0xff00), (0xD908, 0xff0000),
    (0xD908, 0xff000000), (0xD90C, 0xff), (0xD90C, 0xff00), (0xD90C, 0xff0000), (0xD90C, 0xff000000),
];
pub const TSSI_FASTMODE_REGS_FLAT: [(u32, u32); 4] = [(0xD934, 0xff0000), (0xD934, 0xff000000), (0xD938, 0xff), (0xD934, 0xff00)];
pub const TSSI_FASTMODE_REGS_LEVEL: [(u32, u32); 4] = [(0xD930, 0xff0000), (0xD930, 0xff000000), (0xD934, 0xff), (0xD930, 0xff00)];
/// rtw89_8852c_tssi_dbw_table: FLAT, LOW, MID, HIGH.
pub const TSSI_DBW: [[u32; 15]; 4] = [
    [0; 15],
    [0x1d, 0x1d, 0x1d, 0x2f, 0xf, 0xf, 0x2f, 0x38, 0x28, 0x18, 0x8, 0x8, 0x18, 0x28, 0x38],
    [0x24, 0x24, 0x24, 0x3b, 0x13, 0x13, 0x3b, 0x46, 0x32, 0x1e, 0xa, 0xa, 0x1e, 0x32, 0x46],
    [0x2a, 0x2a, 0x2a, 0x46, 0x17, 0x17, 0x46, 0x53, 0x3b, 0x24, 0xc, 0xc, 0x24, 0x3b, 0x53],
];

/// enum rtw89_tssi_bandedge_cfg (phy.h; implicit values).
pub const RTW89_TSSI_BANDEDGE_FLAT: u32 = 0;
pub const RTW89_TSSI_BANDEDGE_LOW: u32 = 1;
pub const RTW89_TSSI_BANDEDGE_MID: u32 = 2;
pub const RTW89_TSSI_BANDEDGE_HIGH: u32 = 3;
pub const RTW89_TSSI_CFG_NUM: u32 = 4;

/// rtw8852c_set_txpwr_ref: the path control registers and offsets.
const TXPWR_REF_PATH: [u32; 2] = [0x5800, 0x7800];
const TXPWR_REF_MASK: u32 = 0x7FFFFFF;
const TXPWR_REF_OFDM: u32 = 0x4;
const TXPWR_REF_CCK: u32 = 0x8;

// ---- the register list ----

/// rtw89_mac_get_txpwr_cr_ax for PHY 0: the address itself, unless it is
/// below `R_AX_PWR_RATE_CTRL`, past `CMAC1_END_ADDR_AX`, or in CMAC1 while
/// the quota mode is SCC (always, without DBCC). Linux logs and skips the
/// write then.
pub const fn txpwr_cr(addr: u32) -> Option<u32> {
    if addr < x::R_AX_PWR_RATE_CTRL || addr > x::CMAC1_END_ADDR_AX { return None; }
    if addr >= x::CMAC1_START_ADDR_AX { return None; }
    Some(addr)
}

/// The values `rtw8852c_set_txpwr` writes for one channel, worked out
/// before the writes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan {
    pub byrate: [u32; BYRATE_WORDS],
    pub offset: u32,
    pub tx_shape_cck: u8,
    pub tx_shape_ofdm: u8,
    /// Per TX count (1TX, 2TX).
    pub limit: [[u32; LMT_WORDS]; 2],
    pub limit_ru: [[u32; LMT_RU_WORDS]; 2],
    /// rtw89_phy_ant_gain_pwr_offset: 0 (no antenna gain on the 8852C).
    pub pwr_ofst: i16,
    /// rtw89_phy_txpwr_mac_to_rf(rtw89_query_sar(path A / B)).
    pub sar_rf: [i16; 2],
}

impl Plan {
    pub fn new(ch: &Chan, reg: &Regulatory, rfe: &Rfe) -> Self {
        let lp = limit_pages(rfe, reg, ch);
        let rp = limit_ru_pages(rfe, reg, ch);
        let limit = [page_words(&lp[0]), page_words(&lp[1])];
        let limit_ru = [page_words(&rp[0]), page_words(&rp[1])];
        Self {
            byrate: byrate_words(&rfe.byr, ch.band),
            offset: offset_field(&rfe.byr, ch.band),
            tx_shape_cck: tx_shape_idx(rfe, reg, ch.band, RTW89_RS_CCK),
            tx_shape_ofdm: tx_shape_idx(rfe, reg, ch.band, RTW89_RS_OFDM),
            limit,
            limit_ru,
            pwr_ofst: 0,
            sar_rf: [mac_to_rf(RTW89_SAR_TXPWR_MAC_MAX); 2],
        }
    }
}

/// Operations `push_set_txpwr` queues at most (2.4 GHz).
pub const SET_TXPWR_OPS: usize = BYRATE_WORDS + 1 + 8 + 15 + 1 + 4 + 2 + 2 * LMT_WORDS + 2 * LMT_RU_WORDS + 5 + 2;

fn mac_write(prog: &mut Prog, addr: u32, v: u32, refused: &mut u32) {
    match txpwr_cr(addr) { Some(a) => prog.push(Act::MacWrite(a, v)), None => *refused += 1 }
}

fn mac_mask(prog: &mut Prog, addr: u32, mask: u32, v: u32, refused: &mut u32) {
    match txpwr_cr(addr) { Some(a) => prog.push(Act::Mac(a, mask, v)), None => *refused += 1 }
}

/// rtw89_phy_tssi_ctrl_set_bandedge_cfg (MAC 0).
fn bandedge(prog: &mut Prog, cfg: u32) {
    if cfg >= RTW89_TSSI_CFG_NUM { return; }
    let regs = if cfg == RTW89_TSSI_BANDEDGE_FLAT { &TSSI_BANDEDGE_REGS_FLAT } else { &TSSI_BANDEDGE_REGS_LEVEL };
    let data = &TSSI_DBW[cfg as usize];
    for (i, (reg, mask)) in regs.iter().enumerate() { prog.push(Act::Mac(*reg, *mask, data[i])); }
    prog.push(Act::Mac(x::R_AX_BANDEDGE_CFG, x::B_AX_BANDEDGE_CFG_IDX_MASK, cfg));
    // rtw89_phy_tssi_ctrl_set_fast_mode_cfg(data[RTW89_TSSI_SBW20]).
    let fast = if cfg == RTW89_TSSI_BANDEDGE_FLAT { &TSSI_FASTMODE_REGS_FLAT } else { &TSSI_FASTMODE_REGS_LEVEL };
    for (reg, mask) in fast { prog.push(Act::Mac(*reg, *mask, data[0])); }
}

/// Queues `rtw8852c_set_txpwr(chan, PHY 0)` on `prog`, in Linux's order.
/// Returns the writes `rtw89_mac_get_txpwr_cr_ax` refused (none, for the
/// fixed PHY 0 addresses; kept as Linux checks).
pub fn push_set_txpwr(prog: &mut Prog, ch: &Chan, plan: &Plan) -> u32 {
    let mut refused = 0;
    // 1. rtw89_phy_set_txpwr_byrate.
    for (i, w) in plan.byrate.iter().enumerate() { mac_write(prog, x::R_AX_PWR_BY_RATE + 4 * i as u32, *w, &mut refused); }
    // 2. rtw89_phy_set_txpwr_offset.
    mac_mask(prog, x::R_AX_PWR_RATE_OFST_CTRL, 0xfffff, plan.offset, &mut refused);
    // 3. rtw8852c_set_tx_shape.
    if ch.band == Band::G2 {
        // rtw8852c_bb_set_tx_shape_dfir (it refuses channels above 14).
        if ch.channel <= 14 {
            let param = if ch.channel == 14 { &DFIR_SHARP_14 } else if plan.tx_shape_cck == 0 { &DFIR_FLAT } else { &DFIR_SHARP };
            for i in 0..8 { prog.push(Act::Bb(DFIR_FILTER[i], DFIR_CFG_MASK, param[i])); }
        }
    }
    bandedge(prog, plan.tx_shape_ofdm as u32);
    prog.push(Act::BbSet(x::R_P0_DAC_COMP_POST_DPD_EN, x::B_P0_DAC_COMP_POST_DPD_EN));
    prog.push(Act::BbSet(x::R_P1_DAC_COMP_POST_DPD_EN, x::B_P1_DAC_COMP_POST_DPD_EN));
    // 4. rtw89_phy_set_txpwr_limit: 1TX page, then 2TX, one address run.
    let mut addr = x::R_AX_PWR_LMT;
    for page in &plan.limit {
        for w in page { mac_write(prog, addr, *w, &mut refused); addr += 4; }
    }
    // 5. rtw89_phy_set_txpwr_limit_ru.
    let mut addr = x::R_AX_PWR_RU_LMT;
    for page in &plan.limit_ru {
        for w in page { mac_write(prog, addr, *w, &mut refused); addr += 4; }
    }
    // 6. rtw8852c_set_txpwr_diff -> rtw8852c_set_txpwr_ref(pwr_ofst).
    mac_mask(prog, x::R_AX_PWR_RATE_CTRL, x::B_AX_PWR_REF, 0, &mut refused);
    let o = plan.pwr_ofst;
    let dec = [if o > 0 { 0 } else { o.unsigned_abs() }, if o > 0 { o as u16 } else { 0 }];
    for (off, i) in [(TXPWR_REF_OFDM, 0), (TXPWR_REF_OFDM, 1), (TXPWR_REF_CCK, 0), (TXPWR_REF_CCK, 1)] {
        prog.push(Act::Bb(TXPWR_REF_PATH[i] + off, TXPWR_REF_MASK, txpwr_ref_word(0, dec[i])));
    }
    // 7. rtw8852c_set_txpwr_sar_diff (PHY 0).
    prog.push(Act::Bb(x::R_TXPWRB, x::B_TXPWRB_MAX, plan.sar_rf[0] as u16 as u32));
    prog.push(Act::Bb(x::R_P1_TXPWRB, x::B_TXPWRB_MAX, plan.sar_rf[1] as u16 as u32));
    refused
}

/// `rtw89_core_set_chip_txpwr` on its own (after a regulatory change):
/// `rtw8852c_set_txpwr` for the current channel, one bounded step per call.
/// Linux skips it while no channel was set (`rtw89_get_entity_state`):
/// the caller runs it only after a `SetChannel` finished.
pub struct SetTxpwr {
    prog: Prog,
    pub plan: Plan,
    pub refused: u32,
}

impl SetTxpwr {
    pub fn new(ch: &Chan, reg: &Regulatory, rfe: &Rfe) -> Self {
        let plan = Plan::new(ch, reg, rfe);
        let mut prog = Prog::new();
        let refused = push_set_txpwr(&mut prog, ch, &plan);
        Self { prog, plan, refused }
    }

    /// `true` when every write is done.
    pub fn advance(&mut self, m: &mut impl Mmio, now_us: u64) -> bool {
        matches!(self.prog.run(m, now_us), Run::Empty)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_follow_linux() {
        assert_eq!(rf_to_mac(-3), -2);
        assert_eq!(mac_to_rf(63), 126);
        assert_eq!(dbm_to_mac(i8::MAX), 63);
        assert_eq!(dbm_to_mac(-40), -64);
        assert_eq!(dbm_without_tolerance(0), -2);
        assert_eq!(dbm_without_tolerance(5), 5);
        assert_eq!(rf_to_bb(-2), -4);
        assert!(SET_TXPWR_OPS <= crate::prog::QUEUE);
    }

    #[test]
    fn conf_entries_follow_linux_sizes() {
        // Header: rsvd0, rsvd1, rfe_type 5, ent_sz 3, num_ents 3.
        let body = [0, 0, 5, 3, 3, 0, 0, 0, 1, 2, 0, 3, 4, 9, 5, 6];
        let c = Conf::parse(&body).unwrap();
        assert_eq!((c.rfe_type, c.ent_sz, c.num_ents), (5, 3, 3));
        // Two whole entries fit; the third is cut by the element's end.
        assert!(!c.whole());
        let mut got = [[0u8; 2]; 3];
        let mut n = 0;
        // A 2-byte struct: an entry whose third byte is not 0 is refused.
        c.for_each::<2>(|e| { got[n] = e; n += 1; });
        assert_eq!(&got[..n], &[[1, 2]]);
        let mut n4 = 0;
        c.for_each::<4>(|e| { assert_eq!(e[3], 0); n4 += 1; });
        assert_eq!(n4, 2);
        // ent_sz 0 walks nothing.
        let z = Conf::parse(&[0, 0, 0, 0, 9, 0, 0, 0, 1]).unwrap();
        let mut k = 0;
        z.for_each::<1>(|_| k += 1);
        assert_eq!(k, 0);
        // A short REGD entry takes Linux's defaults.
        let r = Regd::from_fw_entry(b"US");
        assert_eq!((r.alpha2, r.txpwr_regd, r.func_bitmap), (*b"US", [t::RTW89_NA; 3], 0));
        let r = Regd::from_fw_entry(&[b'X', b'Y', 2, 40, 1, 0xff, 0, 0, 0]);
        assert_eq!((r.txpwr_regd, r.func_bitmap), ([2, t::RTW89_NA, 1], 3));
    }
}
