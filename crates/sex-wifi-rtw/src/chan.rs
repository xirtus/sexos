// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! A channel as Linux rtw89 describes it (`struct rtw89_chan`, built by
//! `rtw89_chan_create` in chan.c): band, center and primary channel,
//! bandwidth, center frequency, subband, the primary 20 MHz channel's
//! position (`pri_ch_idx`, `pri_sb_idx`), and the TX compensation and RFSI
//! bands. Plus the small channel arithmetic of phy.c the channel setup uses:
//! the TX subcarrier index (`rtw89_phy_get_txsc`) and the BB's channel
//! index encoding (`rtw89_encode_chan_idx`).
//!
//! Frequencies follow cfg80211's `ieee80211_channel_to_freq_khz`
//! (net/wireless/util.c) for 2.4, 5 and 6 GHz.

/// enum rtw89_band.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Band {
    G2 = 0,
    G5 = 1,
    G6 = 2,
}

/// enum rtw89_bandwidth (the four this chip runs; 5 / 10 MHz are not
/// offered by rtw89 to mac80211, 320 MHz is 802.11be).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Bw {
    B20 = 0,
    B40 = 1,
    B80 = 2,
    B160 = 3,
}

impl Bw {
    pub const fn mhz(self) -> u32 { 20 << self as u32 }
}

/// enum rtw89_subband (RTW89_CH_5G_BAND_2 = 2 is unused in Linux).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Subband {
    Ch2g = 0,
    Ch5gBand1 = 1,
    Ch5gBand3 = 3,
    Ch5gBand4 = 4,
    Ch6gIdx0 = 5,
    Ch6gIdx1 = 6,
    Ch6gIdx2 = 7,
    Ch6gIdx3 = 8,
    Ch6gIdx4 = 9,
    Ch6gIdx5 = 10,
    Ch6gIdx6 = 11,
    Ch6gIdx7 = 12,
}

/// enum rtw89_tx_comp_band.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TxCompBand {
    G2 = 0,
    G5L = 1,
    G5H = 2,
    G6M = 3,
    G6Uh = 4,
}

/// enum rtw89_sc_offset.
pub const SC_DONT_CARE: u8 = 0;
pub const SC_20_UPPER: u8 = 1;
pub const SC_20_LOWER: u8 = 2;
pub const SC_20_UPMOST: u8 = 3;
pub const SC_20_LOWEST: u8 = 4;
pub const SC_20_UP2X: u8 = 5;
pub const SC_20_LOW2X: u8 = 6;
pub const SC_20_UP3X: u8 = 7;
pub const SC_20_LOW3X: u8 = 8;

/// enum rtw89_rfsi_ctrl_band.
pub const RFSI_CTRL_BAND_5_6GHZ: u8 = 0;
pub const RFSI_CTRL_BAND_2GHZ: u8 = 1;

/// `struct rtw89_chan`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chan {
    /// The center channel (`chan->channel`).
    pub channel: u8,
    pub primary_channel: u8,
    pub band: Band,
    pub bw: Bw,
    /// Center frequency in MHz (`chan->freq`).
    pub freq: u32,
    pub subband: Subband,
    pub tx_comp_band: TxCompBand,
    /// The primary 20 MHz channel's position (`SC_*`).
    pub pri_ch_idx: u8,
    pub pri_sb_idx: u8,
    pub rfsi_band: u8,
}

/// Why `Chan::new` refused a channel. (Linux trusts mac80211's chandef;
/// these are our own checks of the caller's numbers.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChanError {
    /// cfg80211 has no frequency for this channel number in this band.
    NoFrequency(u8),
    /// The primary channel is not one of the 20 MHz channels of the
    /// bandwidth around the center.
    PrimaryOutside,
}

/// `ieee80211_channel_to_freq_khz` / 1000 for 2.4, 5 and 6 GHz; 0 when the
/// channel has no frequency.
pub const fn channel_to_freq(ch: u8, band: Band) -> u32 {
    let c = ch as u32;
    if ch == 0 { return 0; }
    match band {
        Band::G2 => if ch == 14 { 2484 } else if ch < 14 { 2407 + c * 5 } else { 0 },
        Band::G5 => if ch >= 182 && ch <= 196 { 4000 + c * 5 } else { 5000 + c * 5 },
        Band::G6 => if ch == 2 { 5935 } else if ch <= 253 { 5950 + c * 5 } else { 0 },
    }
}

/// rtw89_get_subband_type.
pub const fn subband_of(band: Band, center: u8) -> Subband {
    match band {
        Band::G2 => Subband::Ch2g,
        Band::G5 => match center {
            100..=144 => Subband::Ch5gBand3,
            149..=177 => Subband::Ch5gBand4,
            _ => Subband::Ch5gBand1,
        },
        Band::G6 => match center {
            33..=61 => Subband::Ch6gIdx1,
            65..=93 => Subband::Ch6gIdx2,
            97..=125 => Subband::Ch6gIdx3,
            129..=157 => Subband::Ch6gIdx4,
            161..=189 => Subband::Ch6gIdx5,
            193..=221 => Subband::Ch6gIdx6,
            225..=253 => Subband::Ch6gIdx7,
            _ => Subband::Ch6gIdx0,
        },
    }
}

/// rtw89_get_tx_comp_band.
pub const fn tx_comp_band_of(band: Band, center: u8) -> TxCompBand {
    match band {
        Band::G2 => TxCompBand::G2,
        Band::G5 => if center < 149 { TxCompBand::G5L } else { TxCompBand::G5H },
        Band::G6 => if center < 65 { TxCompBand::G5H } else if center < 193 { TxCompBand::G6M } else { TxCompBand::G6Uh },
    }
}

/// rtw89_get_primary_chan_idx.
pub const fn primary_chan_idx(bw: Bw, center_freq: u32, primary_freq: u32) -> u8 {
    match bw {
        Bw::B20 => SC_DONT_CARE,
        Bw::B40 => if primary_freq > center_freq { SC_20_UPPER } else { SC_20_LOWER },
        Bw::B80 | Bw::B160 => {
            if primary_freq > center_freq {
                SC_20_UPPER + ((primary_freq - center_freq - 10) / 20) as u8 * 2
            } else {
                SC_20_LOWER + ((center_freq - primary_freq - 10) / 20) as u8 * 2
            }
        }
    }
}

/// rtw89_get_primary_sb_idx (u8 arithmetic as in C: the sum is taken in
/// int and truncated to u8 on return).
pub const fn primary_sb_idx(center: u8, primary: u8, bw: Bw) -> u8 {
    const OFST: [i32; 5] = [0, 2, 6, 14, 30];
    ((OFST[bw as usize] + primary as i32 - center as i32) / 4) as u8
}

impl Chan {
    /// `rtw89_chan_create(chan, center, primary, band, bw)`, with our checks
    /// that both channels have a frequency and the primary channel lies in
    /// the bandwidth.
    pub const fn new(band: Band, primary: u8, bw: Bw, center: u8) -> Result<Self, ChanError> {
        let freq = channel_to_freq(center, band);
        if freq == 0 { return Err(ChanError::NoFrequency(center)); }
        let pfreq = channel_to_freq(primary, band);
        if pfreq == 0 { return Err(ChanError::NoFrequency(primary)); }
        let half = bw.mhz() / 2;
        let off = if pfreq > freq { pfreq - freq } else { freq - pfreq };
        let in_bw = match bw {
            Bw::B20 => off == 0,
            _ => off < half && off % 20 == 10,
        };
        if !in_bw { return Err(ChanError::PrimaryOutside); }
        Ok(Self {
            channel: center,
            primary_channel: primary,
            band,
            bw,
            freq,
            subband: subband_of(band, center),
            tx_comp_band: tx_comp_band_of(band, center),
            pri_ch_idx: primary_chan_idx(bw, freq, pfreq),
            pri_sb_idx: primary_sb_idx(center, primary, bw),
            rfsi_band: if matches!(band, Band::G2) { RFSI_CTRL_BAND_2GHZ } else { RFSI_CTRL_BAND_5_6GHZ },
        })
    }

    /// The channel Linux has before any is set (`rtw89_config_default_chandef`:
    /// 2.4 GHz channel 1, 20 MHz).
    pub const DEFAULT: Chan = match Chan::new(Band::G2, 1, Bw::B20, 1) { Ok(c) => c, Err(_) => panic!() };
}

/// rtw89_phy_get_txsc: the TX subcarrier index of the primary channel
/// within a `dbw`-wide part of the channel. 0xff where Linux returns it
/// (a 160 MHz channel whose primary sits nowhere Linux expects).
pub const fn txsc(chan: &Chan, dbw: Bw) -> u8 {
    let (cbw, pri, cen) = (chan.bw, chan.primary_channel, chan.channel);
    if cbw as u8 == dbw as u8 || matches!(cbw, Bw::B20) { return 0; }
    match cbw {
        Bw::B40 => if pri > cen { 1 } else { 2 },
        Bw::B80 => {
            if matches!(dbw, Bw::B20) {
                if pri > cen { (pri - cen) >> 1 } else { ((cen - pri) >> 1) + 1 }
            } else if pri > cen { 9 } else { 10 }
        }
        Bw::B160 => {
            let tmp = if pri > cen { (pri - cen) >> 1 } else { ((cen - pri) >> 1) + 1 };
            match dbw {
                Bw::B20 => tmp,
                Bw::B40 => match tmp {
                    1 | 3 => 9,
                    5 | 7 => 11,
                    2 | 4 => 10,
                    6 | 8 => 12,
                    _ => 0xff,
                },
                _ => if pri > cen { 13 } else { 14 },
            }
        }
        Bw::B20 => 0,
    }
}

/// rtw89_ch_base_table and its indexes.
const CH_BASE: [u8; 16] = [1, 0xff, 36, 100, 132, 149, 0xff, 1, 33, 65, 97, 129, 161, 193, 225, 0xff];

/// rtw89_encode_chan_idx: base index in bits 7:4, offset in 3:0. 0 where
/// Linux warns and returns 0.
pub const fn encode_chan_idx(central: u8, band: Band) -> u8 {
    let (first, last) = match band {
        Band::G2 => return central & 0xf,
        Band::G5 => (2usize, 5usize),
        Band::G6 => (7, 14),
    };
    let mut idx = last;
    loop {
        if central >= CH_BASE[idx] { break; }
        if idx == first { return 0; }
        idx -= 1;
    }
    ((idx as u8) << 4) | (((central - CH_BASE[idx]) >> 1) & 0xf)
}

/// rtw89_subband_to_bb_gain_band: the BB gain table band (2G, 5G L/M/H,
/// 6G L/M/H/UH).
pub const fn bb_gain_band(sb: Subband) -> usize {
    match sb {
        Subband::Ch2g => 0,
        Subband::Ch5gBand1 => 1,
        Subband::Ch5gBand3 => 2,
        Subband::Ch5gBand4 => 3,
        Subband::Ch6gIdx0 | Subband::Ch6gIdx1 => 4,
        Subband::Ch6gIdx2 | Subband::Ch6gIdx3 => 5,
        Subband::Ch6gIdx4 | Subband::Ch6gIdx5 => 6,
        Subband::Ch6gIdx6 | Subband::Ch6gIdx7 => 7,
    }
}

/// rtw89_subband_to_gain_offset_band_of_ofdm: the efuse RX gain offset
/// band (`efuse::GainBand` index) of a subband's OFDM rates.
pub const fn gain_offset_band_ofdm(sb: Subband) -> usize {
    match sb {
        Subband::Ch2g => 1,
        Subband::Ch5gBand1 => 2,
        Subband::Ch5gBand3 => 3,
        Subband::Ch5gBand4 => 4,
        Subband::Ch6gIdx0 => 5,
        Subband::Ch6gIdx1 => 6,
        Subband::Ch6gIdx2 => 7,
        Subband::Ch6gIdx3 => 8,
        Subband::Ch6gIdx4 => 9,
        Subband::Ch6gIdx5 => 10,
        Subband::Ch6gIdx6 => 11,
        Subband::Ch6gIdx7 => 12,
    }
}

/// RTW89_GAIN_OFFSET_2G_CCK.
pub const GAIN_OFFSET_2G_CCK: usize = 0;
