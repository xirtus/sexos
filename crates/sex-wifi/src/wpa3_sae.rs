// SPDX-License-Identifier: GPL-3.0-only
//! WPA3-SAE (RFC 7664 Dragonfly / IEEE 802.11-2020 §12.4) authentication state
//! machine, anti-clogging token handling, commit/confirm frame codec, LRU PMKID
//! cache, and downgrade-attack protection.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use p256::AffinePoint;

use crate::crypto::{ct_eq, hmac_sha256};
use crate::sae::{
    derive_pt, pwe_from_pt, pwe_hunt_and_peck, Error as CryptoSaeError, Sae, COMMIT_LEN, GROUP,
};

/// IEEE 802.11 Authentication Algorithm Number for SAE (IEEE 802.11-2020 Table 9-36).
pub const AUTH_ALG_SAE: u16 = 3;
/// IEEE 802.11 SAE Commit sequence number.
pub const SAE_SEQ_COMMIT: u16 = 1;
/// IEEE 802.11 SAE Confirm sequence number.
pub const SAE_SEQ_CONFIRM: u16 = 2;

/// IEEE 802.11 Status Codes relevant to WPA3-SAE.
pub const STATUS_SUCCESS: u16 = 0;
pub const STATUS_ANTI_CLOGGING_TOKEN_REQUIRED: u16 = 76;
pub const STATUS_UNSUPPORTED_FINITE_CYCLIC_GROUP: u16 = 77;
pub const STATUS_SAE_HASH_TO_ELEMENT: u16 = 126;

/// Size of an SAE Confirm body (`send_confirm: u16` + `confirm: [u8; 32]`).
pub const CONFIRM_LEN: usize = 34;

/// WPA3-SAE authentication state machine states (RFC 7664 §3.3 / IEEE 802.11-2020 §12.4.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaeState {
    Nothing,
    Committed,
    Confirmed,
    Accepted,
}

/// Errors produced by the WPA3-SAE state machine, codec, or downgrade guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaeError {
    /// Failed to derive a Password Element (PWE).
    NoElement,
    /// Invalid or degenerate scalar/mask entropy.
    InvalidEntropy,
    /// Frame is too short or malformed.
    MalformedFrame,
    /// Authentication algorithm is not SAE (`AUTH_ALG_SAE`).
    UnsupportedAuthAlg(u16),
    /// Finite cyclic group is not supported (expected group 19 / NIST P-256).
    UnsupportedGroup(u16),
    /// Peer commit frame failed validation.
    BadCommit,
    /// Peer echoed our exact scalar and element (reflection attack).
    ReflectionAttack,
    /// Peer confirm MAC failed constant-time verification.
    BadConfirm,
    /// Peer confirm counter is replayed or out of order.
    ConfirmReplay,
    /// Received a frame or command invalid for the current state.
    InvalidState { expected: SaeState, actual: SaeState },
    /// Anti-clogging retry limit exceeded.
    AntiCloggingLimitExceeded,
    /// AP rejected authentication with an unexpected status code.
    PeerRejected(u16),
    /// Downgrade attack detected (e.g. WPA2-PSK or Open offered on WPA3-only SSID).
    DowngradeRejected,
    /// Management Frame Protection (802.11w) is mandatory for WPA3-SAE.
    MfpRequired,
}

impl From<CryptoSaeError> for SaeError {
    fn from(e: CryptoSaeError) -> Self {
        match e {
            CryptoSaeError::NoElement => Self::NoElement,
            CryptoSaeError::BadCommit => Self::BadCommit,
            CryptoSaeError::Reflection => Self::ReflectionAttack,
            CryptoSaeError::BadConfirm => Self::BadConfirm,
        }
    }
}

/// Wire representation of an IEEE 802.11 SAE Authentication frame body
/// (`auth_alg || auth_seq || status_code || payload`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaeAuthFrame {
    pub auth_alg: u16,
    pub auth_seq: u16,
    pub status_code: u16,
    pub payload: Vec<u8>,
}

impl SaeAuthFrame {
    pub const HEADER_LEN: usize = 6;

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::HEADER_LEN + self.payload.len());
        out.extend_from_slice(&self.auth_alg.to_le_bytes());
        out.extend_from_slice(&self.auth_seq.to_le_bytes());
        out.extend_from_slice(&self.status_code.to_le_bytes());
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SaeError> {
        if bytes.len() < Self::HEADER_LEN {
            return Err(SaeError::MalformedFrame);
        }
        let auth_alg = u16::from_le_bytes([bytes[0], bytes[1]]);
        if auth_alg != AUTH_ALG_SAE {
            return Err(SaeError::UnsupportedAuthAlg(auth_alg));
        }
        let auth_seq = u16::from_le_bytes([bytes[2], bytes[3]]);
        let status_code = u16::from_le_bytes([bytes[4], bytes[5]]);
        let payload = bytes[Self::HEADER_LEN..].to_vec();
        Ok(Self { auth_alg, auth_seq, status_code, payload })
    }
}

/// Decoded SAE Commit payload (group 19):
/// `[group: u16 LE][anti_clogging_token: N bytes][scalar: 32][element: 64]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SaeCommitPayload {
    pub group: u16,
    pub anti_clogging_token: Vec<u8>,
    pub scalar: [u8; 32],
    pub element: [u8; 64],
}

impl SaeCommitPayload {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(COMMIT_LEN + self.anti_clogging_token.len());
        out.extend_from_slice(&self.group.to_le_bytes());
        out.extend_from_slice(&self.anti_clogging_token);
        out.extend_from_slice(&self.scalar);
        out.extend_from_slice(&self.element);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SaeError> {
        if bytes.len() < COMMIT_LEN {
            return Err(SaeError::MalformedFrame);
        }
        let group = u16::from_le_bytes([bytes[0], bytes[1]]);
        if group != GROUP {
            return Err(SaeError::UnsupportedGroup(group));
        }
        let token_len = bytes.len() - COMMIT_LEN;
        let anti_clogging_token = bytes[2..2 + token_len].to_vec();
        let tail = &bytes[2 + token_len..];
        let mut scalar = [0u8; 32];
        let mut element = [0u8; 64];
        scalar.copy_from_slice(&tail[..32]);
        element.copy_from_slice(&tail[32..96]);
        Ok(Self { group, anti_clogging_token, scalar, element })
    }

    /// Returns the 98-byte canonical commit body without the anti-clogging token.
    pub fn canonical_body(&self) -> [u8; COMMIT_LEN] {
        let mut out = [0u8; COMMIT_LEN];
        out[..2].copy_from_slice(&self.group.to_le_bytes());
        out[2..34].copy_from_slice(&self.scalar);
        out[34..98].copy_from_slice(&self.element);
        out
    }
}

/// Decoded SAE Confirm payload: `[send_confirm: u16 LE][confirm: 32]`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaeConfirmPayload {
    pub send_confirm: u16,
    pub confirm: [u8; 32],
}

impl SaeConfirmPayload {
    pub fn encode(&self) -> [u8; CONFIRM_LEN] {
        let mut out = [0u8; CONFIRM_LEN];
        out[..2].copy_from_slice(&self.send_confirm.to_le_bytes());
        out[2..34].copy_from_slice(&self.confirm);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, SaeError> {
        if bytes.len() != CONFIRM_LEN {
            return Err(SaeError::MalformedFrame);
        }
        let send_confirm = u16::from_le_bytes([bytes[0], bytes[1]]);
        let mut confirm = [0u8; 32];
        confirm.copy_from_slice(&bytes[2..34]);
        Ok(Self { send_confirm, confirm })
    }
}

/// Derived session keys after an accepted WPA3-SAE exchange.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SaeSessionKeys {
    pub kck: [u8; 32],
    pub pmk: [u8; 32],
    pub pmkid: [u8; 16],
}

/// Action returned by `SaeStateMachine::handle_commit`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SaeCommitOutcome {
    /// Peer requested an anti-clogging token; transmit the regenerated Commit frame.
    RetryCommitWithToken(SaeAuthFrame),
    /// Peer Commit accepted; transmit our Confirm frame and await peer Confirm.
    SendConfirm(SaeAuthFrame),
}

/// Stateless anti-clogging token generator/verifier for AP/hotspot mode (RFC 7664 §3.1).
#[derive(Clone, Copy, Debug)]
pub struct AntiCloggingIssuer {
    secret: [u8; 32],
}

impl AntiCloggingIssuer {
    pub fn new(secret: [u8; 32]) -> Self {
        Self { secret }
    }

    /// Generates a 32-byte HMAC-SHA256 anti-clogging token bound to `peer_mac` and `group`.
    pub fn issue(&self, peer_mac: &[u8; 6], group: u16) -> [u8; 32] {
        hmac_sha256(&self.secret, &[b"SAE-ACT", peer_mac, &group.to_le_bytes()])
    }

    /// Verifies a peer's anti-clogging token in constant time.
    pub fn verify(&self, peer_mac: &[u8; 6], group: u16, token: &[u8]) -> bool {
        let expected = self.issue(peer_mac, group);
        ct_eq(&expected, token)
    }

    /// Builds an IEEE 802.11 SAE Commit response requesting an anti-clogging token.
    pub fn build_token_request(&self, peer_mac: &[u8; 6], group: u16) -> SaeAuthFrame {
        let token = self.issue(peer_mac, group);
        let mut payload = Vec::with_capacity(2 + token.len());
        payload.extend_from_slice(&group.to_le_bytes());
        payload.extend_from_slice(&token);
        SaeAuthFrame {
            auth_alg: AUTH_ALG_SAE,
            auth_seq: SAE_SEQ_COMMIT,
            status_code: STATUS_ANTI_CLOGGING_TOKEN_REQUIRED,
            payload,
        }
    }
}

/// WPA3-SAE Dragonfly authentication state machine.
pub struct SaeStateMachine {
    sae: Sae,
    state: SaeState,
    use_h2e: bool,
    anti_clogging_token: Option<Vec<u8>>,
    anti_clogging_retries: u8,
    max_anti_clogging_retries: u8,
    send_confirm: u16,
    peer_send_confirm: Option<u16>,
}

impl SaeStateMachine {
    /// Creates a new SAE state machine using Hash-to-Element (H2E, required on 6 GHz).
    pub fn new_h2e(
        ssid: &[u8],
        password: &[u8],
        password_id: Option<&[u8]>,
        own_mac: &[u8; 6],
        peer_mac: &[u8; 6],
        rand: &[u8; 32],
        mask: &[u8; 32],
    ) -> Result<Self, SaeError> {
        let pt = derive_pt(ssid, password, password_id);
        let pwe = pwe_from_pt(&pt, own_mac, peer_mac);
        Self::from_pwe(pwe, true, rand, mask)
    }

    /// Creates a new SAE state machine using Hunting-and-Pecking (2.4/5 GHz compatibility).
    pub fn new_hunt_and_peck(
        password: &[u8],
        own_mac: &[u8; 6],
        peer_mac: &[u8; 6],
        rand: &[u8; 32],
        mask: &[u8; 32],
    ) -> Result<Self, SaeError> {
        let pwe = pwe_hunt_and_peck(own_mac, peer_mac, password)?;
        Self::from_pwe(pwe, false, rand, mask)
    }

    fn from_pwe(
        pwe: AffinePoint,
        use_h2e: bool,
        rand: &[u8; 32],
        mask: &[u8; 32],
    ) -> Result<Self, SaeError> {
        let sae = Sae::new(pwe, rand, mask).ok_or(SaeError::InvalidEntropy)?;
        Ok(Self {
            sae,
            state: SaeState::Nothing,
            use_h2e,
            anti_clogging_token: None,
            anti_clogging_retries: 0,
            max_anti_clogging_retries: 3,
            send_confirm: 0,
            peer_send_confirm: None,
        })
    }

    pub fn state(&self) -> SaeState {
        self.state
    }

    pub fn anti_clogging_token(&self) -> Option<&[u8]> {
        self.anti_clogging_token.as_deref()
    }

    pub fn is_accepted(&self) -> bool {
        self.state == SaeState::Accepted
    }

    pub fn keys(&self) -> Option<SaeSessionKeys> {
        if self.state == SaeState::Accepted {
            Some(SaeSessionKeys { kck: self.sae.kck, pmk: self.sae.pmk, pmkid: self.sae.pmkid })
        } else {
            None
        }
    }

    fn build_commit_frame(&self) -> SaeAuthFrame {
        let raw = self.sae.commit();
        let mut scalar = [0u8; 32];
        let mut element = [0u8; 64];
        scalar.copy_from_slice(&raw[2..34]);
        element.copy_from_slice(&raw[34..98]);
        let commit = SaeCommitPayload {
            group: GROUP,
            anti_clogging_token: self.anti_clogging_token.clone().unwrap_or_default(),
            scalar,
            element,
        };
        SaeAuthFrame {
            auth_alg: AUTH_ALG_SAE,
            auth_seq: SAE_SEQ_COMMIT,
            status_code: if self.use_h2e { STATUS_SAE_HASH_TO_ELEMENT } else { STATUS_SUCCESS },
            payload: commit.encode(),
        }
    }

    /// Initiates the SAE exchange (`Nothing -> Committed`) and produces the Commit frame.
    pub fn start_commit(&mut self) -> Result<SaeAuthFrame, SaeError> {
        if self.state != SaeState::Nothing {
            return Err(SaeError::InvalidState {
                expected: SaeState::Nothing,
                actual: self.state,
            });
        }
        self.state = SaeState::Committed;
        Ok(self.build_commit_frame())
    }

    /// Handles a received SAE Commit frame (`Committed -> Confirmed` or anti-clogging retry).
    pub fn handle_commit(&mut self, frame: &SaeAuthFrame) -> Result<SaeCommitOutcome, SaeError> {
        if frame.auth_alg != AUTH_ALG_SAE {
            return Err(SaeError::UnsupportedAuthAlg(frame.auth_alg));
        }
        if frame.auth_seq != SAE_SEQ_COMMIT {
            return Err(SaeError::MalformedFrame);
        }
        if self.state != SaeState::Committed {
            return Err(SaeError::InvalidState {
                expected: SaeState::Committed,
                actual: self.state,
            });
        }

        if frame.status_code == STATUS_ANTI_CLOGGING_TOKEN_REQUIRED {
            if frame.payload.len() < 3 {
                return Err(SaeError::MalformedFrame);
            }
            let group = u16::from_le_bytes([frame.payload[0], frame.payload[1]]);
            if group != GROUP {
                return Err(SaeError::UnsupportedGroup(group));
            }
            if self.anti_clogging_retries >= self.max_anti_clogging_retries {
                return Err(SaeError::AntiCloggingLimitExceeded);
            }
            self.anti_clogging_retries += 1;
            self.anti_clogging_token = Some(frame.payload[2..].to_vec());
            return Ok(SaeCommitOutcome::RetryCommitWithToken(self.build_commit_frame()));
        }

        let valid_status = frame.status_code == STATUS_SUCCESS
            || (self.use_h2e && frame.status_code == STATUS_SAE_HASH_TO_ELEMENT);
        if !valid_status {
            return Err(SaeError::PeerRejected(frame.status_code));
        }

        let commit = SaeCommitPayload::decode(&frame.payload)?;
        let canonical = commit.canonical_body();
        self.sae.process_commit(&canonical)?;

        self.send_confirm = self.send_confirm.saturating_add(1);
        let confirm_bytes = self.sae.confirm(self.send_confirm);
        self.state = SaeState::Confirmed;

        Ok(SaeCommitOutcome::SendConfirm(SaeAuthFrame {
            auth_alg: AUTH_ALG_SAE,
            auth_seq: SAE_SEQ_CONFIRM,
            status_code: STATUS_SUCCESS,
            payload: confirm_bytes.to_vec(),
        }))
    }

    /// Handles a received SAE Confirm frame (`Confirmed -> Accepted`) with constant-time
    /// MAC verification and replay checking.
    pub fn handle_confirm(&mut self, frame: &SaeAuthFrame) -> Result<SaeSessionKeys, SaeError> {
        if frame.auth_alg != AUTH_ALG_SAE {
            return Err(SaeError::UnsupportedAuthAlg(frame.auth_alg));
        }
        if frame.auth_seq != SAE_SEQ_CONFIRM {
            return Err(SaeError::MalformedFrame);
        }
        if frame.status_code != STATUS_SUCCESS {
            return Err(SaeError::PeerRejected(frame.status_code));
        }
        if self.state != SaeState::Confirmed {
            return Err(SaeError::InvalidState {
                expected: SaeState::Confirmed,
                actual: self.state,
            });
        }

        let confirm = SaeConfirmPayload::decode(&frame.payload)?;
        if let Some(prev) = self.peer_send_confirm {
            if confirm.send_confirm <= prev && confirm.send_confirm != u16::MAX {
                return Err(SaeError::ConfirmReplay);
            }
        }

        let encoded = confirm.encode();
        self.sae.check_confirm(&encoded)?;
        self.peer_send_confirm = Some(confirm.send_confirm);
        self.state = SaeState::Accepted;

        Ok(SaeSessionKeys { kck: self.sae.kck, pmk: self.sae.pmk, pmkid: self.sae.pmkid })
    }
}

/// Entry stored in the LRU PMKID cache for fast re-association / roaming.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PmkidEntry {
    pub bssid: [u8; 6],
    pub ssid: Vec<u8>,
    pub pmkid: [u8; 16],
    pub pmk: [u8; 32],
    pub created_ms: u64,
    pub lifetime_ms: u64,
}

impl PmkidEntry {
    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.created_ms) >= self.lifetime_ms
    }
}

/// Fixed-capacity LRU cache of derived PMK/PMKID pairs keyed by `(bssid, ssid)` or `pmkid`.
#[derive(Clone, Debug)]
pub struct PmkidCache {
    capacity: usize,
    entries: VecDeque<PmkidEntry>,
}

impl PmkidCache {
    pub fn new(capacity: usize) -> Self {
        Self { capacity: capacity.max(1), entries: VecDeque::with_capacity(capacity.max(1)) }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Inserts or refreshes a PMKID entry as the most-recently-used item.
    pub fn insert(&mut self, entry: PmkidEntry) {
        if let Some(pos) = self
            .entries
            .iter()
            .position(|e| e.bssid == entry.bssid && e.ssid == entry.ssid)
        {
            self.entries.remove(pos);
        }
        while self.entries.len() >= self.capacity {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }

    /// Looks up a non-expired entry by `(bssid, ssid)` and promotes it to MRU.
    pub fn lookup(&mut self, bssid: &[u8; 6], ssid: &[u8], now_ms: u64) -> Option<&PmkidEntry> {
        self.prune_expired(now_ms);
        let pos = self.entries.iter().position(|e| &e.bssid == bssid && e.ssid == ssid)?;
        let item = self.entries.remove(pos)?;
        self.entries.push_back(item);
        self.entries.back()
    }

    /// Looks up a non-expired entry by `pmkid` in constant time and promotes it to MRU.
    pub fn lookup_by_pmkid(&mut self, pmkid: &[u8; 16], now_ms: u64) -> Option<&PmkidEntry> {
        self.prune_expired(now_ms);
        let pos = self.entries.iter().position(|e| ct_eq(&e.pmkid, pmkid))?;
        let item = self.entries.remove(pos)?;
        self.entries.push_back(item);
        self.entries.back()
    }

    pub fn invalidate_bssid(&mut self, bssid: &[u8; 6]) {
        self.entries.retain(|e| &e.bssid != bssid);
    }

    pub fn prune_expired(&mut self, now_ms: u64) {
        self.entries.retain(|e| !e.is_expired(now_ms));
    }
}

/// Configured security policy for a saved or target SSID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SecurityPolicy {
    /// Strict WPA3-Personal (SAE or FT-SAE only; MFP required).
    Wpa3Only,
    /// WPA3-Transition mode (prefers SAE; may allow WPA2-PSK unless pinned to WPA3).
    Wpa3Transition,
    /// Legacy WPA2-Personal.
    Wpa2Only,
}

/// AKM suites advertised by an Access Point in its RSN IE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfferedAkm {
    FtSae,
    SaeExtKey,
    Sae,
    Wpa2PskSha256,
    Wpa2Psk,
    Open,
}

impl OfferedAkm {
    pub fn is_wpa3_sae(self) -> bool {
        matches!(self, Self::FtSae | Self::SaeExtKey | Self::Sae)
    }
}

/// AP security advertisement extracted from a Beacon/Probe Response RSN IE.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApSecurityOffer<'a> {
    pub offered_akms: &'a [OfferedAkm],
    pub mfp_capable: bool,
    pub mfp_required: bool,
    /// True if the AP previously sent a WPA3 Transition Disable indication for this SSID.
    pub transition_disabled: bool,
}

/// Validates an AP's offered AKMs against the configured SSID policy and refuses
/// downgrade attacks (e.g. WPA2-PSK or Open on a WPA3-only or transition-disabled SSID).
pub fn negotiate_akm(
    policy: SecurityPolicy,
    offer: &ApSecurityOffer<'_>,
) -> Result<OfferedAkm, SaeError> {
    let pick_sae = || {
        [OfferedAkm::FtSae, OfferedAkm::SaeExtKey, OfferedAkm::Sae]
            .into_iter()
            .find(|akm| offer.offered_akms.contains(akm))
    };

    let effective_policy = if offer.transition_disabled && policy == SecurityPolicy::Wpa3Transition
    {
        SecurityPolicy::Wpa3Only
    } else {
        policy
    };

    match effective_policy {
        SecurityPolicy::Wpa3Only => {
            let sae_akm = pick_sae().ok_or(SaeError::DowngradeRejected)?;
            if !offer.mfp_capable || !offer.mfp_required {
                return Err(SaeError::MfpRequired);
            }
            Ok(sae_akm)
        }
        SecurityPolicy::Wpa3Transition => {
            if let Some(sae_akm) = pick_sae() {
                if !offer.mfp_capable {
                    return Err(SaeError::MfpRequired);
                }
                Ok(sae_akm)
            } else if offer.offered_akms.contains(&OfferedAkm::Wpa2PskSha256) {
                Ok(OfferedAkm::Wpa2PskSha256)
            } else if offer.offered_akms.contains(&OfferedAkm::Wpa2Psk) {
                Ok(OfferedAkm::Wpa2Psk)
            } else {
                Err(SaeError::DowngradeRejected)
            }
        }
        SecurityPolicy::Wpa2Only => {
            if offer.offered_akms.contains(&OfferedAkm::Wpa2PskSha256) {
                Ok(OfferedAkm::Wpa2PskSha256)
            } else if offer.offered_akms.contains(&OfferedAkm::Wpa2Psk) {
                Ok(OfferedAkm::Wpa2Psk)
            } else {
                Err(SaeError::DowngradeRejected)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STA_MAC: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    const AP_MAC: [u8; 6] = [0x02, 0xaa, 0xbb, 0xcc, 0xdd, 0xee];

    const STA_RAND: [u8; 32] = [0x11; 32];
    const STA_MASK: [u8; 32] = [0x22; 32];
    const AP_RAND: [u8; 32] = [0x33; 32];
    const AP_MASK: [u8; 32] = [0x44; 32];

    #[test]
    fn sae_h2e_commit_confirm_handshake_and_anti_clogging() {
        let ssid = b"SexOS-6E-Lab";
        let password = b"correct-horse-battery-staple";

        let mut sta =
            SaeStateMachine::new_h2e(ssid, password, None, &STA_MAC, &AP_MAC, &STA_RAND, &STA_MASK)
                .unwrap();
        let mut ap =
            SaeStateMachine::new_h2e(ssid, password, None, &AP_MAC, &STA_MAC, &AP_RAND, &AP_MASK)
                .unwrap();

        assert_eq!(sta.state(), SaeState::Nothing);
        assert_eq!(ap.state(), SaeState::Nothing);

        // 1. STA sends initial Commit (no anti-clogging token).
        let sta_commit_1 = sta.start_commit().unwrap();
        assert_eq!(sta.state(), SaeState::Committed);
        let decoded_1 = SaeCommitPayload::decode(&sta_commit_1.payload).unwrap();
        assert!(decoded_1.anti_clogging_token.is_empty());

        // 2. AP challenges STA with Anti-Clogging Token (status 76).
        let issuer = AntiCloggingIssuer::new([0x99; 32]);
        let token_req = issuer.build_token_request(&STA_MAC, GROUP);
        let token_req_wire = token_req.encode();
        let token_req_parsed = SaeAuthFrame::decode(&token_req_wire).unwrap();

        let sta_commit_2 = match sta.handle_commit(&token_req_parsed).unwrap() {
            SaeCommitOutcome::RetryCommitWithToken(frame) => frame,
            SaeCommitOutcome::SendConfirm(_) => panic!("expected anti-clogging retry"),
        };
        assert_eq!(sta.state(), SaeState::Committed);
        let decoded_2 = SaeCommitPayload::decode(&sta_commit_2.payload).unwrap();
        assert_eq!(decoded_2.anti_clogging_token.len(), 32);
        assert!(issuer.verify(&STA_MAC, GROUP, &decoded_2.anti_clogging_token));

        // 3. AP starts its Commit and processes STA's token-bearing Commit.
        let ap_commit = ap.start_commit().unwrap();
        let ap_confirm = match ap.handle_commit(&sta_commit_2).unwrap() {
            SaeCommitOutcome::SendConfirm(f) => f,
            SaeCommitOutcome::RetryCommitWithToken(_) => panic!("unexpected retry"),
        };
        assert_eq!(ap.state(), SaeState::Confirmed);

        // 4. STA processes AP's Commit and emits Confirm.
        let sta_confirm = match sta.handle_commit(&ap_commit).unwrap() {
            SaeCommitOutcome::SendConfirm(f) => f,
            SaeCommitOutcome::RetryCommitWithToken(_) => panic!("unexpected retry"),
        };
        assert_eq!(sta.state(), SaeState::Confirmed);

        // 5. Tampered Confirm MAC must fail constant-time check without advancing state.
        let mut tampered = ap_confirm.clone();
        tampered.payload[10] ^= 0x01;
        assert_eq!(sta.handle_confirm(&tampered), Err(SaeError::BadConfirm));
        assert_eq!(sta.state(), SaeState::Confirmed);

        // 6. Authentic Confirms complete both sides with matching PMK/PMKID/KCK.
        let sta_keys = sta.handle_confirm(&ap_confirm).unwrap();
        let ap_keys = ap.handle_confirm(&sta_confirm).unwrap();
        assert_eq!(sta.state(), SaeState::Accepted);
        assert_eq!(ap.state(), SaeState::Accepted);
        assert_eq!(sta_keys, ap_keys);
        assert_eq!(sta.keys(), Some(sta_keys));
    }

    #[test]
    fn sae_hunt_and_peck_and_reflection_protection() {
        let mut sta = SaeStateMachine::new_hunt_and_peck(
            b"hunter2-sae",
            &STA_MAC,
            &AP_MAC,
            &STA_RAND,
            &STA_MASK,
        )
        .unwrap();
        let sta_commit = sta.start_commit().unwrap();
        // Reflecting STA's own commit back must be rejected.
        assert_eq!(sta.handle_commit(&sta_commit), Err(SaeError::ReflectionAttack));
    }

    #[test]
    fn downgrade_guard_refuses_wpa2_psk_on_wpa3_only_and_transition_disabled() {
        let wpa2_only_offer = ApSecurityOffer {
            offered_akms: &[OfferedAkm::Wpa2Psk, OfferedAkm::Wpa2PskSha256],
            mfp_capable: true,
            mfp_required: true,
            transition_disabled: false,
        };
        assert_eq!(
            negotiate_akm(SecurityPolicy::Wpa3Only, &wpa2_only_offer),
            Err(SaeError::DowngradeRejected)
        );

        let open_offer = ApSecurityOffer {
            offered_akms: &[OfferedAkm::Open],
            mfp_capable: false,
            mfp_required: false,
            transition_disabled: false,
        };
        assert_eq!(
            negotiate_akm(SecurityPolicy::Wpa3Only, &open_offer),
            Err(SaeError::DowngradeRejected)
        );

        // Missing MFP on WPA3-only must also be refused.
        let sae_no_mfp = ApSecurityOffer {
            offered_akms: &[OfferedAkm::Sae],
            mfp_capable: true,
            mfp_required: false,
            transition_disabled: false,
        };
        assert_eq!(
            negotiate_akm(SecurityPolicy::Wpa3Only, &sae_no_mfp),
            Err(SaeError::MfpRequired)
        );

        // Transition-disabled SSID must refuse downgrade to WPA2-PSK even in Wpa3Transition policy.
        let transition_disabled_downgrade = ApSecurityOffer {
            offered_akms: &[OfferedAkm::Wpa2Psk],
            mfp_capable: true,
            mfp_required: true,
            transition_disabled: true,
        };
        assert_eq!(
            negotiate_akm(SecurityPolicy::Wpa3Transition, &transition_disabled_downgrade),
            Err(SaeError::DowngradeRejected)
        );

        // Valid FT-SAE + SAE offer selects FT-SAE when MFP is required.
        let valid_wpa3 = ApSecurityOffer {
            offered_akms: &[OfferedAkm::Sae, OfferedAkm::FtSae],
            mfp_capable: true,
            mfp_required: true,
            transition_disabled: false,
        };
        assert_eq!(negotiate_akm(SecurityPolicy::Wpa3Only, &valid_wpa3), Ok(OfferedAkm::FtSae));
    }

    #[test]
    fn pmkid_lru_cache_hits_evicts_and_expires() {
        let mut cache = PmkidCache::new(2);
        let bssid_a = [0x00, 0x11, 0x22, 0x33, 0x44, 0x01];
        let bssid_b = [0x00, 0x11, 0x22, 0x33, 0x44, 0x02];
        let bssid_c = [0x00, 0x11, 0x22, 0x33, 0x44, 0x03];

        cache.insert(PmkidEntry {
            bssid: bssid_a,
            ssid: b"CorpWiFi".to_vec(),
            pmkid: [0xaa; 16],
            pmk: [0x1a; 32],
            created_ms: 1_000,
            lifetime_ms: 60_000,
        });
        cache.insert(PmkidEntry {
            bssid: bssid_b,
            ssid: b"CorpWiFi".to_vec(),
            pmkid: [0xbb; 16],
            pmk: [0x1b; 32],
            created_ms: 2_000,
            lifetime_ms: 60_000,
        });

        // Access A so B becomes LRU.
        let hit_a = cache.lookup(&bssid_a, b"CorpWiFi", 5_000).unwrap();
        assert_eq!(hit_a.pmkid, [0xaa; 16]);

        // Inserting C evicts B (LRU), keeping A and C.
        cache.insert(PmkidEntry {
            bssid: bssid_c,
            ssid: b"CorpWiFi".to_vec(),
            pmkid: [0xcc; 16],
            pmk: [0x1c; 32],
            created_ms: 6_000,
            lifetime_ms: 10_000,
        });
        assert_eq!(cache.len(), 2);
        assert!(cache.lookup(&bssid_b, b"CorpWiFi", 7_000).is_none());
        assert!(cache.lookup_by_pmkid(&[0xaa; 16], 7_000).is_some());
        assert!(cache.lookup_by_pmkid(&[0xcc; 16], 7_000).is_some());

        // C expires at 6_000 + 10_000 = 16_000.
        assert!(cache.lookup_by_pmkid(&[0xcc; 16], 16_000).is_none());
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn sae_codec_rejects_bad_group_and_anti_clogging_limit() {
        let mut sta = SaeStateMachine::new_h2e(
            b"SexOS-6E",
            b"secret-pass",
            None,
            &STA_MAC,
            &AP_MAC,
            &STA_RAND,
            &STA_MASK,
        )
        .unwrap();
        let _ = sta.start_commit().unwrap();

        // Unsupported group (20 instead of 19) in Commit payload is rejected.
        let mut bad_group = [0u8; COMMIT_LEN];
        bad_group[0..2].copy_from_slice(&20u16.to_le_bytes());
        assert_eq!(SaeCommitPayload::decode(&bad_group), Err(SaeError::UnsupportedGroup(20)));

        // Exceeding anti-clogging retry limit (max 3) returns AntiCloggingLimitExceeded.
        let issuer = AntiCloggingIssuer::new([0x55; 32]);
        let req = issuer.build_token_request(&STA_MAC, GROUP);
        for _ in 0..3 {
            assert!(matches!(
                sta.handle_commit(&req),
                Ok(SaeCommitOutcome::RetryCommitWithToken(_))
            ));
        }
        assert_eq!(sta.handle_commit(&req), Err(SaeError::AntiCloggingLimitExceeded));
    }
}
