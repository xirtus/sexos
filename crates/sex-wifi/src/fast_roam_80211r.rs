// SPDX-License-Identifier: GPL-3.0-only
//! IEEE 802.11r/k/v Fast BSS Transition, Wi-Fi 6/6E/7 band-steering roam scorer,
//! anti-ping-pong hysteresis/dwell guard, FT mobility-domain key hierarchy
//! (`PMK-R0` / `PMK-R1` / `FT-PTK`), and Hotspot AP Beacon IE builder.

use alloc::vec::Vec;
use sha2::{Digest, Sha256};

use crate::crypto::kdf_sha256;

/// IEEE 802.11 Information Element IDs used by WPA3 + 802.11r/k/v beacons.
pub const IE_SSID: u8 = 0x00;
pub const IE_BSS_LOAD: u8 = 0x0b;
pub const IE_RSN: u8 = 0x30;
pub const IE_MOBILITY_DOMAIN: u8 = 0x36;
pub const IE_RRM_ENABLED_CAPABILITIES: u8 = 0x46;
pub const IE_EXTENDED_CAPABILITIES: u8 = 0x7f;

/// Wi-Fi operating frequency band.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WifiBand {
    Ghz2_4,
    Ghz5,
    Ghz6,
}

impl WifiBand {
    /// Classifies an IEEE 802.11 center frequency in MHz into its band.
    pub const fn from_freq_mhz(freq_mhz: u16) -> Option<Self> {
        match freq_mhz {
            2412..=2484 => Some(Self::Ghz2_4),
            5160..=5885 => Some(Self::Ghz5),
            5925..=7125 => Some(Self::Ghz6),
            _ => None,
        }
    }

    /// Maximum legal channel width in MHz for this band (Wi-Fi 7 allows 320 MHz on 6 GHz).
    pub const fn max_channel_width_mhz(self) -> u16 {
        match self {
            Self::Ghz2_4 => 40,
            Self::Ghz5 => 160,
            Self::Ghz6 => 320,
        }
    }
}

/// Candidate BSS discovered via passive/active scan or 802.11k Neighbor Report / 802.11v BTM.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BssCandidate {
    pub bssid: [u8; 6],
    pub ssid: Vec<u8>,
    pub band: WifiBand,
    pub channel: u8,
    pub freq_mhz: u16,
    /// Received signal strength in dBm (typical range: `-95..=-20`).
    pub rssi_dbm: i8,
    /// Estimated noise floor in dBm (typical: `-95`).
    pub noise_floor_dbm: i8,
    /// Operating channel width in MHz (`20..=320`).
    pub channel_width_mhz: u16,
    /// BSS channel utilization / load percentage (`0..=100`).
    pub bss_load_pct: u8,
    /// Optional 802.11r Mobility Domain Identifier (MDID).
    pub ft_mobility_domain: Option<u16>,
    /// True if AP advertises 802.11k Radio Measurement (Neighbor Reports).
    pub supports_80211k: bool,
    /// True if AP advertises 802.11v BSS Transition Management.
    pub supports_80211v: bool,
    /// Optional 802.11v BTM candidate preference (`0..=255`, higher is preferred).
    pub btm_preference: Option<u8>,
}

impl BssCandidate {
    /// Signal-to-noise ratio in dB, clamped to `>= 0`.
    pub fn snr_db(&self) -> i32 {
        (self.rssi_dbm as i32 - self.noise_floor_dbm as i32).max(0)
    }

    /// Clamped channel width within IEEE 802.11be range (`20..=320` MHz).
    pub fn effective_width_mhz(&self) -> u16 {
        self.channel_width_mhz.clamp(20, 320)
    }
}

/// Tunable parameters for band-steering and anti-ping-pong roaming.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoamConfig {
    /// Minimum acceptable RSSI for a roam target (dBm).
    pub min_rssi_dbm: i8,
    /// Emergency RSSI threshold below which dwell-time guard is bypassed (dBm).
    pub emergency_rssi_dbm: i8,
    /// Minimum score improvement over the current AP required to roam (anti-ping-pong).
    pub hysteresis_score: i32,
    /// Minimum dwell time (ms) on the current AP before non-emergency roaming.
    pub min_dwell_ms: u64,
    /// Band preference bonuses (`band_bonus_6ghz > band_bonus_5ghz > band_bonus_2_4ghz`).
    pub band_bonus_6ghz: i32,
    pub band_bonus_5ghz: i32,
    pub band_bonus_2_4ghz: i32,
    /// Bonus for staying within the same 802.11r Mobility Domain (Fast BSS Transition).
    pub ft_same_md_bonus: i32,
}

impl Default for RoamConfig {
    fn default() -> Self {
        Self {
            min_rssi_dbm: -82,
            emergency_rssi_dbm: -80,
            hysteresis_score: 15,
            min_dwell_ms: 5_000,
            band_bonus_6ghz: 24,
            band_bonus_5ghz: 14,
            band_bonus_2_4ghz: 0,
            ft_same_md_bonus: 10,
        }
    }
}

/// Explanation when `RoamEngine::evaluate` decides not to roam.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StayReason {
    /// No eligible candidate APs found.
    NoCandidates,
    /// Dwell timer has not elapsed and current signal is above emergency threshold.
    DwellGuardActive,
    /// Best candidate does not beat current AP by at least `hysteresis_score`.
    BelowHysteresis,
    /// Current AP is already the highest-scoring AP.
    CurrentIsBest,
}

/// Result of evaluating roam candidates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoamDecision {
    Stay {
        reason: StayReason,
        current_score: i32,
    },
    Roam {
        target_bssid: [u8; 6],
        target_score: i32,
        current_score: i32,
        fast_transition: bool,
    },
}

/// IEEE 802.11r/k/v band-steering roam scorer with hysteresis and dwell-time guard.
#[derive(Clone, Debug)]
pub struct RoamEngine {
    config: RoamConfig,
    current_bssid: Option<[u8; 6]>,
    associated_since_ms: u64,
    roam_count: u32,
}

impl RoamEngine {
    pub fn new(config: RoamConfig) -> Self {
        Self { config, current_bssid: None, associated_since_ms: 0, roam_count: 0 }
    }

    pub fn config(&self) -> &RoamConfig {
        &self.config
    }

    pub fn current_bssid(&self) -> Option<[u8; 6]> {
        self.current_bssid
    }

    pub fn roam_count(&self) -> u32 {
        self.roam_count
    }

    /// Records association or completion of a roam to `bssid` at `now_ms`.
    pub fn set_associated(&mut self, bssid: [u8; 6], now_ms: u64) {
        if self.current_bssid.is_some() && self.current_bssid != Some(bssid) {
            self.roam_count = self.roam_count.saturating_add(1);
        }
        self.current_bssid = Some(bssid);
        self.associated_since_ms = now_ms;
    }

    /// Computes a composite score for `cand` factoring in RSSI, SNR, channel width
    /// (`20..=320 MHz`), BSS load %, band preference (`6 GHz > 5 GHz > 2.4 GHz`),
    /// 802.11r same-MD fast transition, and 802.11v BTM preference.
    pub fn score_candidate(&self, cand: &BssCandidate, current_mdid: Option<u16>) -> i32 {
        // 1. RSSI score: map [-95, -35] dBm -> [0, 60].
        let rssi_clamped = (cand.rssi_dbm as i32).clamp(-95, -35);
        let rssi_score = rssi_clamped + 95;

        // 2. SNR score: 0..=40 dB -> 0..=20 points.
        let snr_score = (cand.snr_db().clamp(0, 40)) / 2;

        // 3. Channel width bonus (20..=320 MHz).
        let width_score = match cand.effective_width_mhz() {
            20..=39 => 0,
            40..=79 => 6,
            80..=159 => 12,
            160..=319 => 18,
            320 => 24,
            _ => 0,
        };

        // 4. BSS load penalty: 0..=100% -> 0..=30 point penalty.
        let load_clamped = cand.bss_load_pct.min(100) as i32;
        let load_penalty = (load_clamped * 30) / 100;

        // 5. Band preference (6 GHz > 5 GHz > 2.4 GHz), applied when signal is usable.
        let band_score = if cand.rssi_dbm >= self.config.min_rssi_dbm {
            match cand.band {
                WifiBand::Ghz6 => self.config.band_bonus_6ghz,
                WifiBand::Ghz5 => self.config.band_bonus_5ghz,
                WifiBand::Ghz2_4 => self.config.band_bonus_2_4ghz,
            }
        } else {
            0
        };

        // 6. 802.11r Fast Transition same-mobility-domain bonus.
        let ft_bonus = match (current_mdid, cand.ft_mobility_domain) {
            (Some(cur), Some(md)) if cur == md => self.config.ft_same_md_bonus,
            _ => 0,
        };

        // 7. 802.11v BTM preference bonus (0..=8 points).
        let btm_bonus = match cand.btm_preference {
            Some(pref) => (pref as i32) / 32,
            None => 0,
        };

        rssi_score + snr_score + width_score + band_score + ft_bonus + btm_bonus - load_penalty
    }

    /// Evaluates `candidates` against the `current` AP at `now_ms`.
    pub fn evaluate(
        &self,
        current: Option<&BssCandidate>,
        candidates: &[BssCandidate],
        now_ms: u64,
    ) -> RoamDecision {
        let Some(cur) = current else {
            // Not currently associated: pick the highest-scoring eligible candidate.
            let mut best: Option<(&BssCandidate, i32)> = None;
            for cand in candidates {
                if cand.rssi_dbm < self.config.min_rssi_dbm {
                    continue;
                }
                let score = self.score_candidate(cand, None);
                if best.map_or(true, |(_, best_score)| score > best_score) {
                    best = Some((cand, score));
                }
            }
            return match best {
                Some((cand, score)) => RoamDecision::Roam {
                    target_bssid: cand.bssid,
                    target_score: score,
                    current_score: i32::MIN,
                    fast_transition: false,
                },
                None => RoamDecision::Stay {
                    reason: StayReason::NoCandidates,
                    current_score: i32::MIN,
                },
            };
        };

        let current_score = self.score_candidate(cur, cur.ft_mobility_domain);

        // Enforce dwell-time anti-ping-pong guard unless current signal is critically low.
        let dwell_elapsed = now_ms.saturating_sub(self.associated_since_ms);
        let is_emergency = cur.rssi_dbm <= self.config.emergency_rssi_dbm;
        if !is_emergency && dwell_elapsed < self.config.min_dwell_ms {
            return RoamDecision::Stay { reason: StayReason::DwellGuardActive, current_score };
        }

        let mut best: Option<(&BssCandidate, i32)> = None;
        for cand in candidates {
            if cand.bssid == cur.bssid || cand.ssid != cur.ssid {
                continue;
            }
            if cand.rssi_dbm < self.config.min_rssi_dbm {
                continue;
            }
            let score = self.score_candidate(cand, cur.ft_mobility_domain);
            if best.map_or(true, |(_, best_score)| score > best_score) {
                best = Some((cand, score));
            }
        }

        let Some((best_cand, best_score)) = best else {
            return RoamDecision::Stay { reason: StayReason::NoCandidates, current_score };
        };

        if best_score <= current_score {
            return RoamDecision::Stay { reason: StayReason::CurrentIsBest, current_score };
        }

        // Apply hysteresis guard (relaxed in emergency RSSI conditions).
        let required_margin = if is_emergency { 1 } else { self.config.hysteresis_score };
        if best_score < current_score + required_margin {
            return RoamDecision::Stay { reason: StayReason::BelowHysteresis, current_score };
        }

        let fast_transition = match (cur.ft_mobility_domain, best_cand.ft_mobility_domain) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        };

        RoamDecision::Roam {
            target_bssid: best_cand.bssid,
            target_score: best_score,
            current_score,
            fast_transition,
        }
    }
}

/// IEEE 802.11r Mobility Domain descriptor (Element ID `0x36`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MobilityDomain {
    pub mdid: u16,
    /// Bit 0 of FT Capability and Policy: Fast BSS Transition over DS.
    pub over_ds: bool,
    /// Bit 1 of FT Capability and Policy: Resource Request Protocol Capability.
    pub resource_req_proto: bool,
}

impl MobilityDomain {
    pub const fn ft_capability_byte(self) -> u8 {
        (self.over_ds as u8) | ((self.resource_req_proto as u8) << 1)
    }

    pub const fn encode_body(self) -> [u8; 3] {
        let md = self.mdid.to_le_bytes();
        [md[0], md[1], self.ft_capability_byte()]
    }

    pub fn decode_body(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != 3 {
            return None;
        }
        Some(Self {
            mdid: u16::from_le_bytes([bytes[0], bytes[1]]),
            over_ds: bytes[2] & 0x01 != 0,
            resource_req_proto: bytes[2] & 0x02 != 0,
        })
    }
}

/// Derived IEEE 802.11r First-Level Key (`PMK-R0`) and its identifier (`PMKR0Name`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PmkR0 {
    pub key: [u8; 32],
    pub name: [u8; 16],
}

/// Derived IEEE 802.11r Second-Level Key (`PMK-R1`) and its identifier (`PMKR1Name`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PmkR1 {
    pub key: [u8; 32],
    pub name: [u8; 16],
}

/// Derived IEEE 802.11r Pairwise Transient Key (`FT-PTK`: KCK, KEK, TK).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FtPtk {
    pub kck: [u8; 16],
    pub kek: [u8; 16],
    pub tk: [u8; 16],
}

/// Derives `PMK-R0` and `PMKR0Name` per IEEE 802.11-2020 §12.7.1.7.3.
///
/// - `R0-Key-Data = KDF-Hash-384(xxkey, "FT-R0", SSIDlength || SSID || MDID || R0KHlength || R0KH-ID || S0KH-ID)`
/// - `PMK-R0 = R0-Key-Data[0..32]`
/// - `PMK-R0Name-Salt = R0-Key-Data[32..48]`
/// - `PMKR0Name = Truncate-128(SHA-256("FT-R0N" || PMK-R0Name-Salt))`
pub fn derive_pmk_r0(
    xxkey: &[u8; 32],
    ssid: &[u8],
    mdid: u16,
    r0kh_id: &[u8],
    s0kh_id: &[u8; 6],
) -> PmkR0 {
    let ssid_len = ssid.len().min(32);
    let r0kh_len = r0kh_id.len().min(48);
    let mut ctx = Vec::with_capacity(1 + ssid_len + 2 + 1 + r0kh_len + 6);
    ctx.push(ssid_len as u8);
    ctx.extend_from_slice(&ssid[..ssid_len]);
    ctx.extend_from_slice(&mdid.to_le_bytes());
    ctx.push(r0kh_len as u8);
    ctx.extend_from_slice(&r0kh_id[..r0kh_len]);
    ctx.extend_from_slice(s0kh_id);

    let mut r0_key_data = [0u8; 48];
    kdf_sha256(xxkey, b"FT-R0", &ctx, &mut r0_key_data);

    let mut key = [0u8; 32];
    key.copy_from_slice(&r0_key_data[..32]);
    let salt = &r0_key_data[32..48];

    let mut hasher = Sha256::new();
    hasher.update(b"FT-R0N");
    hasher.update(salt);
    let digest = hasher.finalize();
    let mut name = [0u8; 16];
    name.copy_from_slice(&digest[..16]);

    PmkR0 { key, name }
}

/// Derives `PMK-R1` and `PMKR1Name` per IEEE 802.11-2020 §12.7.1.7.4.
///
/// - `PMK-R1 = KDF-Hash-256(PMK-R0, "FT-R1", R1KH-ID || S1KH-ID)`
/// - `PMKR1Name = Truncate-128(SHA-256("FT-R1N" || PMKR0Name || R1KH-ID || S1KH-ID))`
pub fn derive_pmk_r1(pmk_r0: &PmkR0, r1kh_id: &[u8; 6], s1kh_id: &[u8; 6]) -> PmkR1 {
    let mut ctx = [0u8; 12];
    ctx[..6].copy_from_slice(r1kh_id);
    ctx[6..12].copy_from_slice(s1kh_id);

    let mut key = [0u8; 32];
    kdf_sha256(&pmk_r0.key, b"FT-R1", &ctx, &mut key);

    let mut hasher = Sha256::new();
    hasher.update(b"FT-R1N");
    hasher.update(pmk_r0.name);
    hasher.update(r1kh_id);
    hasher.update(s1kh_id);
    let digest = hasher.finalize();
    let mut name = [0u8; 16];
    name.copy_from_slice(&digest[..16]);

    PmkR1 { key, name }
}

/// Derives `FT-PTK` (KCK, KEK, TK) from `PMK-R1` per IEEE 802.11-2020 §12.7.1.7.5.
///
/// - `PTK = KDF-Hash-384(PMK-R1, "FT-PTK", SNonce || ANonce || BSSID || STA-ADDR)`
pub fn derive_ft_ptk(
    pmk_r1: &PmkR1,
    snonce: &[u8; 32],
    anonce: &[u8; 32],
    bssid: &[u8; 6],
    sta_addr: &[u8; 6],
) -> FtPtk {
    let mut ctx = [0u8; 76];
    ctx[..32].copy_from_slice(snonce);
    ctx[32..64].copy_from_slice(anonce);
    ctx[64..70].copy_from_slice(bssid);
    ctx[70..76].copy_from_slice(sta_addr);

    let mut ptk = [0u8; 48];
    kdf_sha256(&pmk_r1.key, b"FT-PTK", &ctx, &mut ptk);

    let mut kck = [0u8; 16];
    let mut kek = [0u8; 16];
    let mut tk = [0u8; 16];
    kck.copy_from_slice(&ptk[0..16]);
    kek.copy_from_slice(&ptk[16..32]);
    tk.copy_from_slice(&ptk[32..48]);
    FtPtk { kck, kek, tk }
}

/// A parsed IEEE 802.11 Information Element (`id`, `body`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ie<'a> {
    pub id: u8,
    pub body: &'a [u8],
}

/// Parses a contiguous buffer of TLV-encoded IEEE 802.11 Information Elements.
pub fn parse_ie_list(mut bytes: &[u8]) -> Option<Vec<Ie<'_>>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        if bytes.len() < 2 {
            return None;
        }
        let id = bytes[0];
        let len = bytes[1] as usize;
        if bytes.len() < 2 + len {
            return None;
        }
        out.push(Ie { id, body: &bytes[2..2 + len] });
        bytes = &bytes[2 + len..];
    }
    Some(out)
}

/// Builder for Hotspot AP Beacon / Probe Response Information Elements
/// supporting WPA3-SAE, 802.11r Mobility Domain, 802.11k RRM, 802.11v BTM, and BSS Load.
#[derive(Clone, Debug, Default)]
pub struct HotspotBeaconIeBuilder {
    buf: Vec<u8>,
}

impl HotspotBeaconIeBuilder {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    fn push_ie(&mut self, id: u8, body: &[u8]) {
        debug_assert!(body.len() <= u8::MAX as usize);
        self.buf.push(id);
        self.buf.push(body.len() as u8);
        self.buf.extend_from_slice(body);
    }

    /// Appends the SSID IE (`0x00`), truncated to the 32-byte IEEE 802.11 maximum.
    pub fn with_ssid(mut self, ssid: &[u8]) -> Self {
        let len = ssid.len().min(32);
        self.push_ie(IE_SSID, &ssid[..len]);
        self
    }

    /// Appends a WPA3-SAE RSN IE (`0x30`) using CCMP-128, MFPC+MFPR, SAE (`00-0F-AC:8`),
    /// and optionally FT-SAE (`00-0F-AC:9`) when `enable_ft_sae` is true.
    pub fn with_rsn_wpa3(mut self, enable_ft_sae: bool) -> Self {
        const OUI_CCMP128: [u8; 4] = [0x00, 0x0f, 0xac, 0x04];
        const OUI_SAE: [u8; 4] = [0x00, 0x0f, 0xac, 0x08];
        const OUI_FT_SAE: [u8; 4] = [0x00, 0x0f, 0xac, 0x09];

        let mut body = Vec::with_capacity(26);
        body.extend_from_slice(&1u16.to_le_bytes()); // RSN version 1
        body.extend_from_slice(&OUI_CCMP128); // Group Data Cipher Suite
        body.extend_from_slice(&1u16.to_le_bytes()); // Pairwise Cipher Suite Count
        body.extend_from_slice(&OUI_CCMP128); // Pairwise Cipher Suite
        let akm_count: u16 = if enable_ft_sae { 2 } else { 1 };
        body.extend_from_slice(&akm_count.to_le_bytes());
        body.extend_from_slice(&OUI_SAE);
        if enable_ft_sae {
            body.extend_from_slice(&OUI_FT_SAE);
        }
        // RSN Capabilities: MFPR (bit 6 = 0x0040) | MFPC (bit 7 = 0x0080).
        let rsn_caps: u16 = 0x00c0;
        body.extend_from_slice(&rsn_caps.to_le_bytes());

        self.push_ie(IE_RSN, &body);
        self
    }

    /// Appends an 802.11r Mobility Domain Element (`0x36`).
    pub fn with_mobility_domain(mut self, md: MobilityDomain) -> Self {
        let body = md.encode_body();
        self.push_ie(IE_MOBILITY_DOMAIN, &body);
        self
    }

    /// Appends a QBSS / BSS Load Element (`0x0B`) with `channel_utilization_pct` (`0..=100`).
    pub fn with_bss_load(
        mut self,
        sta_count: u16,
        channel_utilization_pct: u8,
        available_admission_cap: u16,
    ) -> Self {
        let util_u8 = ((channel_utilization_pct.min(100) as u16) * 255 / 100) as u8;
        let mut body = [0u8; 5];
        body[0..2].copy_from_slice(&sta_count.to_le_bytes());
        body[2] = util_u8;
        body[3..5].copy_from_slice(&available_admission_cap.to_le_bytes());
        self.push_ie(IE_BSS_LOAD, &body);
        self
    }

    /// Appends an 802.11k RRM Enabled Capabilities IE (`0x46`) advertising Neighbor Reports.
    pub fn with_80211k_rrm(mut self) -> Self {
        // Bit 1 of byte 0 = Neighbor Report Capability; Bit 4 = Beacon Passive; Bit 5 = Beacon Active.
        let body = [0x32, 0x00, 0x00, 0x00, 0x00];
        self.push_ie(IE_RRM_ENABLED_CAPABILITIES, &body);
        self
    }

    /// Appends an 802.11v Extended Capabilities IE (`0x7F`) advertising BSS Transition Management.
    pub fn with_80211v_btm(mut self) -> Self {
        // Bit 19 (byte 2, bit 3 = 0x08) = BSS Transition Management.
        let body = [0x00, 0x00, 0x08, 0x00, 0x00, 0x00, 0x00, 0x40];
        self.push_ie(IE_EXTENDED_CAPABILITIES, &body);
        self
    }

    pub fn build(self) -> Vec<u8> {
        self.buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_candidate(
        bssid_tail: u8,
        band: WifiBand,
        rssi_dbm: i8,
        width_mhz: u16,
        load_pct: u8,
        mdid: Option<u16>,
    ) -> BssCandidate {
        let freq_mhz = match band {
            WifiBand::Ghz2_4 => 2437,
            WifiBand::Ghz5 => 5180,
            WifiBand::Ghz6 => 6135,
        };
        BssCandidate {
            bssid: [0x02, 0xaa, 0xbb, 0xcc, 0xdd, bssid_tail],
            ssid: b"SexOS-TriBand".to_vec(),
            band,
            channel: 36,
            freq_mhz,
            rssi_dbm,
            noise_floor_dbm: -95,
            channel_width_mhz: width_mhz,
            bss_load_pct: load_pct,
            ft_mobility_domain: mdid,
            supports_80211k: true,
            supports_80211v: true,
            btm_preference: None,
        }
    }

    #[test]
    fn band_steering_prefers_6ghz_over_5ghz_over_2_4ghz() {
        let engine = RoamEngine::new(RoamConfig::default());
        let ap_24 = mk_candidate(1, WifiBand::Ghz2_4, -55, 20, 20, Some(0x1234));
        let ap_5 = mk_candidate(2, WifiBand::Ghz5, -55, 80, 20, Some(0x1234));
        let ap_6 = mk_candidate(3, WifiBand::Ghz6, -55, 160, 20, Some(0x1234));
        let ap_6_wifi7 = mk_candidate(4, WifiBand::Ghz6, -55, 320, 20, Some(0x1234));

        let s_24 = engine.score_candidate(&ap_24, Some(0x1234));
        let s_5 = engine.score_candidate(&ap_5, Some(0x1234));
        let s_6 = engine.score_candidate(&ap_6, Some(0x1234));
        let s_6_320 = engine.score_candidate(&ap_6_wifi7, Some(0x1234));

        assert!(s_6_320 > s_6);
        assert!(s_6 > s_5);
        assert!(s_5 > s_24);

        // From 2.4 GHz after dwell time, engine steers to 6 GHz 320 MHz with FT enabled.
        let mut roam = RoamEngine::new(RoamConfig::default());
        roam.set_associated(ap_24.bssid, 1_000);
        let decision = roam.evaluate(Some(&ap_24), &[ap_5, ap_6, ap_6_wifi7.clone()], 10_000);
        assert!(matches!(
            decision,
            RoamDecision::Roam {
                target_bssid,
                fast_transition: true,
                ..
            } if target_bssid == ap_6_wifi7.bssid
        ));
    }

    #[test]
    fn anti_ping_pong_hysteresis_and_dwell_time_guard() {
        let cfg = RoamConfig {
            hysteresis_score: 15,
            min_dwell_ms: 5_000,
            emergency_rssi_dbm: -80,
            ..RoamConfig::default()
        };
        let mut engine = RoamEngine::new(cfg);

        let cur = mk_candidate(1, WifiBand::Ghz5, -62, 80, 15, Some(0x4242));
        let slightly_better = mk_candidate(2, WifiBand::Ghz5, -58, 80, 15, Some(0x4242));
        let much_better = mk_candidate(3, WifiBand::Ghz6, -52, 160, 5, Some(0x4242));

        engine.set_associated(cur.bssid, 10_000);

        // 1. Before dwell time elapses (12_000 < 10_000 + 5_000), stay even if much_better exists.
        let d_dwell = engine.evaluate(Some(&cur), &[much_better.clone()], 12_000);
        assert!(matches!(
            d_dwell,
            RoamDecision::Stay { reason: StayReason::DwellGuardActive, .. }
        ));

        // 2. After dwell time, a small RSSI bump (+4 dBm -> +6 pts < 15 hysteresis) must stay.
        let d_hyst = engine.evaluate(Some(&cur), &[slightly_better], 16_000);
        assert!(matches!(
            d_hyst,
            RoamDecision::Stay { reason: StayReason::BelowHysteresis, .. }
        ));

        // 3. After dwell time, a clear winner exceeds hysteresis and triggers FT roam.
        let d_roam = engine.evaluate(Some(&cur), &[much_better.clone()], 16_000);
        assert!(matches!(
            d_roam,
            RoamDecision::Roam {
                target_bssid,
                fast_transition: true,
                ..
            } if target_bssid == much_better.bssid
        ));

        // 4. Emergency RSSI (-81 <= -80) bypasses dwell guard immediately.
        let dying = mk_candidate(1, WifiBand::Ghz5, -81, 80, 15, Some(0x4242));
        let d_emerg = engine.evaluate(Some(&dying), &[much_better.clone()], 10_500);
        assert!(matches!(
            d_emerg,
            RoamDecision::Roam { target_bssid, .. } if target_bssid == much_better.bssid
        ));
    }

    #[test]
    fn ft_80211r_key_hierarchy_derivation_and_domain_separation() {
        let xxkey = [0x5a; 32];
        let ssid = b"SexOS-Enterprise";
        let mdid = 0x2525;
        let r0kh_id = b"r0kh.sexos.local";
        let sta_mac = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
        let ap1_bssid = [0x02, 0xaa, 0x00, 0x00, 0x00, 0x01];
        let ap2_bssid = [0x02, 0xaa, 0x00, 0x00, 0x00, 0x02];

        let pmk_r0 = derive_pmk_r0(&xxkey, ssid, mdid, r0kh_id, &sta_mac);
        let pmk_r0_same = derive_pmk_r0(&xxkey, ssid, mdid, r0kh_id, &sta_mac);
        assert_eq!(pmk_r0, pmk_r0_same);

        // Different MDID yields distinct PMK-R0 and PMKR0Name.
        let pmk_r0_other_md = derive_pmk_r0(&xxkey, ssid, 0x2526, r0kh_id, &sta_mac);
        assert_ne!(pmk_r0.key, pmk_r0_other_md.key);
        assert_ne!(pmk_r0.name, pmk_r0_other_md.name);

        // Different target APs (R1KH-ID) yield distinct PMK-R1 and PMKR1Name.
        let pmk_r1_ap1 = derive_pmk_r1(&pmk_r0, &ap1_bssid, &sta_mac);
        let pmk_r1_ap2 = derive_pmk_r1(&pmk_r0, &ap2_bssid, &sta_mac);
        assert_ne!(pmk_r1_ap1.key, pmk_r1_ap2.key);
        assert_ne!(pmk_r1_ap1.name, pmk_r1_ap2.name);

        // PTK derivation produces non-zero KCK, KEK, TK that depend on nonces and BSSID.
        let snonce = [0x12; 32];
        let anonce = [0x34; 32];
        let ptk_1 = derive_ft_ptk(&pmk_r1_ap1, &snonce, &anonce, &ap1_bssid, &sta_mac);
        let ptk_2 = derive_ft_ptk(&pmk_r1_ap2, &snonce, &anonce, &ap2_bssid, &sta_mac);
        assert_ne!(ptk_1.tk, [0u8; 16]);
        assert_ne!(ptk_1.tk, ptk_2.tk);
        assert_ne!(ptk_1.kck, ptk_1.kek);
        assert_ne!(ptk_1.kek, ptk_1.tk);
    }

    #[test]
    fn hotspot_beacon_ie_builder_round_trips_all_elements() {
        let md = MobilityDomain { mdid: 0xbeef, over_ds: true, resource_req_proto: false };
        let ies_raw = HotspotBeaconIeBuilder::new()
            .with_ssid(b"SexOS-Hotspot")
            .with_rsn_wpa3(true)
            .with_mobility_domain(md)
            .with_bss_load(4, 25, 16_000)
            .with_80211k_rrm()
            .with_80211v_btm()
            .build();

        let ies = parse_ie_list(&ies_raw).expect("valid IE list");
        assert_eq!(ies.len(), 6);
        assert_eq!(ies[0].id, IE_SSID);
        assert_eq!(ies[0].body, b"SexOS-Hotspot");

        assert_eq!(ies[1].id, IE_RSN);
        // RSN body has 2 AKMs (SAE + FT-SAE) and MFPR|MFPC = 0x00c0 at the end.
        assert_eq!(&ies[1].body[ies[1].body.len() - 2..], &0x00c0u16.to_le_bytes());

        assert_eq!(ies[2].id, IE_MOBILITY_DOMAIN);
        assert_eq!(MobilityDomain::decode_body(ies[2].body), Some(md));

        assert_eq!(ies[3].id, IE_BSS_LOAD);
        assert_eq!(u16::from_le_bytes([ies[3].body[0], ies[3].body[1]]), 4);

        assert_eq!(ies[4].id, IE_RRM_ENABLED_CAPABILITIES);
        assert_ne!(ies[4].body[0] & 0x02, 0); // Neighbor Report bit

        assert_eq!(ies[5].id, IE_EXTENDED_CAPABILITIES);
        assert_ne!(ies[5].body[2] & 0x08, 0); // BSS Transition Management bit 19
    }

    #[test]
    fn bss_load_congestion_and_band_classification() {
        assert_eq!(WifiBand::from_freq_mhz(2437), Some(WifiBand::Ghz2_4));
        assert_eq!(WifiBand::from_freq_mhz(5180), Some(WifiBand::Ghz5));
        assert_eq!(WifiBand::from_freq_mhz(6135), Some(WifiBand::Ghz6));
        assert_eq!(WifiBand::from_freq_mhz(900), None);

        let engine = RoamEngine::new(RoamConfig::default());
        let congested = mk_candidate(1, WifiBand::Ghz6, -55, 160, 95, Some(0x1111));
        let quiet = mk_candidate(2, WifiBand::Ghz6, -57, 160, 5, Some(0x1111));
        assert!(engine.score_candidate(&quiet, Some(0x1111)) > engine.score_candidate(&congested, Some(0x1111)));

        // Unassociated evaluation picks the quiet AP.
        let decision = engine.evaluate(None, &[congested, quiet.clone()], 1_000);
        assert!(matches!(
            decision,
            RoamDecision::Roam { target_bssid, fast_transition: false, .. }
                if target_bssid == quiet.bssid
        ));
    }
}
