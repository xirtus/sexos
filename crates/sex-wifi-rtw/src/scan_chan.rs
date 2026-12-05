// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The default scan channel list: what nl80211 puts in a scan request that
//! names no frequencies (every channel of the wiphy's bands that is not
//! disabled, band by band), with the flags cfg80211's regulatory code gives
//! each channel, and the split cfg80211 makes because rtw89 sets
//! `WIPHY_FLAG_SPLIT_SCAN_6GHZ` on the 8852C (`support_rnr` false): 2.4 and
//! 5 GHz first, 6 GHz in a second request.
//!
//! - The channels are rtw89's (core.c `rtw89_channels_2ghz`, `_5ghz`,
//!   `_6ghz`): 2.4 GHz 1-14, 5 GHz 36-177 (the last three are UNII-4),
//!   6 GHz 1-233.
//! - The regulatory rules are cfg80211's (`struct ieee80211_reg_rule`:
//!   frequency range, NO_IR, DFS); a channel is enabled when a rule holds
//!   its whole 20 MHz (`freq_reg_info` / `reg_does_bw_fit`), with the
//!   rule's NO_IR / DFS turned into IEEE80211_CHAN_NO_IR / _RADAR
//!   (`handle_channel`). `WORLD` is cfg80211's built-in world domain "00"
//!   (net/wireless/reg.c `world_regdom`).
//! - rtw89's own policy then disables more (regd.c
//!   `rtw89_regd_apply_policy_unii4`, `_6ghz`): with the worldwide regd
//!   (alpha2 "00", not in the country map) both UNII-4 and all of 6 GHz;
//!   for a country, UNII-4 unless ACPI allowed it (without ACPI only "US"
//!   is allowed: `RTW89_ACPI_CONF_UNII4_US` is assumed when the DSM cannot
//!   be evaluated) and 6 GHz when the country's 6 GHz regulation is N/A.
//!   `Policy` carries those two answers.
//!
//! Without the cfg80211 regulatory database a country's rules must come
//! from the caller (`default_channels` takes any rule list); `WORLD` is
//! the only table built in.

use crate::chan::{channel_to_freq, Band};
use crate::scan::ScanChannel;

/// rtw89_channels_2ghz, rtw89_channels_5ghz, rtw89_channels_6ghz.
pub const CHANNELS_2GHZ: [u8; 14] = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14];
pub const CHANNELS_5GHZ: [u8; 28] = [36, 40, 44, 48, 52, 56, 60, 64, 100, 104, 108, 112, 116, 120, 124, 128, 132, 136,
    140, 144, 149, 153, 157, 161, 165, 169, 173, 177];
/// RTW89_5GHZ_UNII4_START_INDEX: 169, 173, 177.
pub const UNII4_START_INDEX: usize = 25;
pub const CHANNELS_6GHZ: [u8; 59] = [1, 5, 9, 13, 17, 21, 25, 29, 33, 37, 41, 45, 49, 53, 57, 61, 65, 69, 73, 77, 81, 85,
    89, 93, 97, 101, 105, 109, 113, 117, 121, 125, 129, 133, 137, 141, 145, 149, 153, 157, 161, 165, 169, 173, 177, 181,
    185, 189, 193, 197, 201, 205, 209, 213, 217, 221, 225, 229, 233];
/// Every channel of the three bands.
pub const ALL: usize = CHANNELS_2GHZ.len() + CHANNELS_5GHZ.len() + CHANNELS_6GHZ.len();

/// One regulatory rule (kHz as cfg80211 keeps them, NL80211_RRF_NO_IR,
/// NL80211_RRF_DFS; bandwidth, power and the other flags do not change
/// what a scan does).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegRule {
    pub start_khz: u32,
    pub end_khz: u32,
    pub no_ir: bool,
    pub dfs: bool,
}

const fn rule(start_mhz: u32, end_mhz: u32, no_ir: bool, dfs: bool) -> RegRule {
    RegRule { start_khz: start_mhz * 1000, end_khz: end_mhz * 1000, no_ir, dfs }
}

/// cfg80211's world regulatory domain "00" (`world_regdom`), without the
/// 60 GHz rule.
pub const WORLD: [RegRule; 7] = [
    rule(2412 - 10, 2462 + 10, false, false),
    rule(2467 - 10, 2472 + 10, true, false),
    rule(2484 - 10, 2484 + 10, true, false),
    rule(5180 - 10, 5240 + 10, true, false),
    rule(5260 - 10, 5320 + 10, true, true),
    rule(5500 - 10, 5720 + 10, true, true),
    rule(5745 - 10, 5825 + 10, true, false),
];

/// rtw89's band policy on top of the rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    /// UNII-4 (5 GHz 169-177) not blocked.
    pub unii4: bool,
    /// 6 GHz not blocked and applicable.
    pub band_6ghz: bool,
}

impl Policy {
    /// The worldwide regd ("00"): `rtw89_regd_get_index` finds no entry,
    /// so both are blocked.
    pub const WORLDWIDE: Policy = Policy { unii4: false, band_6ghz: false };
}

/// `handle_channel` for one 20 MHz channel: `None` when disabled.
pub fn channel_flags(rules: &[RegRule], band: Band, ch: u8) -> Option<ScanChannel> {
    let f = channel_to_freq(ch, band) * 1000;
    let r = rules.iter().find(|r| f >= r.start_khz + 10_000 && f + 10_000 <= r.end_khz)?;
    Some(ScanChannel { band, ch, no_ir: r.no_ir, radar: r.dfs })
}

/// nl80211's default channel list (all enabled channels, 2.4 then 5 then
/// 6 GHz) into `out`; returns how many. `out` must hold `ALL`.
pub fn default_channels(rules: &[RegRule], policy: Policy, out: &mut [ScanChannel]) -> usize {
    let mut n = 0;
    let mut add = |band: Band, ch: u8, n: &mut usize| {
        if let Some(c) = channel_flags(rules, band, ch) { out[*n] = c; *n += 1; }
    };
    for &c in &CHANNELS_2GHZ { add(Band::G2, c, &mut n); }
    for (i, &c) in CHANNELS_5GHZ.iter().enumerate() {
        if i >= UNII4_START_INDEX && !policy.unii4 { continue; }
        add(Band::G5, c, &mut n);
    }
    if policy.band_6ghz {
        for &c in &CHANNELS_6GHZ { add(Band::G6, c, &mut n); }
    }
    n
}

/// cfg80211_scan with WIPHY_FLAG_SPLIT_SCAN_6GHZ: the first request holds
/// the non-6 GHz channels, the second (`cfg80211_scan_6ghz`, without
/// NL80211_SCAN_FLAG_COLOCATED_6GHZ) every 6 GHz channel of the original.
/// Returns (first, second); either may be empty (with no 2.4/5 GHz channel
/// cfg80211 goes straight to the 6 GHz part).
pub fn split_6ghz<'a>(list: &[ScanChannel], first: &'a mut [ScanChannel], second: &'a mut [ScanChannel])
    -> (&'a [ScanChannel], &'a [ScanChannel])
{
    let (mut a, mut b) = (0, 0);
    for c in list {
        if c.band == Band::G6 { second[b] = *c; b += 1; } else { first[a] = *c; a += 1; }
    }
    (&first[..a], &second[..b])
}
