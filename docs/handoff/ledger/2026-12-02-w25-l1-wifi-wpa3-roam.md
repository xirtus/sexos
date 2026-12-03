# Wave 25, Lane 1 — Wi-Fi 6/6E/7 WPA3-SAE & 802.11r/k/v Fast Roaming

- **Branch**: `next-wave/w25-l1-wifi-wpa3-roam`
- **Worktree**: `.worktrees/next-wave/l1-kernel-pass2`
- **Scope**: `crates/sex-wifi/src/wpa3_sae.rs`, `crates/sex-wifi/src/fast_roam_80211r.rs`, `crates/sex-wifi/src/lib.rs`, `docs/handoff/ledger/2026-12-02-w25-l1-wifi-wpa3-roam.md`
- **Status**: COMPLETE

---

## Summary of Changes

### 1. WPA3-SAE Dragonfly State Machine (`crates/sex-wifi/src/wpa3_sae.rs`)
- Implemented `#![no_std]` + `alloc` WPA3-SAE (RFC 7664 / IEEE 802.11-2020 §12.4) state machine (`SaeStateMachine`) with `SaeState::{Nothing, Committed, Confirmed, Accepted}` supporting both Hash-to-Element (H2E) and Hunting-and-Pecking on group 19 (NIST P-256).
- Added wire codecs for IEEE 802.11 SAE Authentication frames (`SaeAuthFrame`), variable-length anti-clogging Commit payloads (`SaeCommitPayload`), and Confirm payloads (`SaeConfirmPayload`).
- Added stateless HMAC-SHA256 anti-clogging token issuer/verifier (`AntiCloggingIssuer`) and client-side status-76 retry handling with retry cap.
- Enforced constant-time Confirm-MAC verification (`crate::crypto::ct_eq`), reflection-attack rejection, and confirm counter replay checks.
- Implemented LRU `PmkidCache` with TTL expiration, BSSID/SSID lookup, and constant-time PMKID lookup.
- Implemented downgrade-attack guard (`negotiate_akm`, `SecurityPolicy`, `OfferedAkm`, `ApSecurityOffer`) refusing WPA2-PSK/Open downgrades and missing 802.11w MFP on `Wpa3Only` or transition-disabled SSIDs.

### 2. IEEE 802.11r/k/v Fast Roaming & Band-Steering (`crates/sex-wifi/src/fast_roam_80211r.rs`)
- Implemented `#![no_std]` + `alloc` roam scorer (`RoamEngine`, `RoamConfig`, `BssCandidate`, `WifiBand::{Ghz2_4, Ghz5, Ghz6}`, `RoamDecision`, `StayReason`).
- Candidate scoring combines RSSI/SNR, channel width (`20..=320 MHz` including Wi-Fi 7 320 MHz), BSS load congestion penalty (`0..=100%`), band preference (`6 GHz > 5 GHz > 2.4 GHz`), 802.11r same-mobility-domain FT bonus, and 802.11v BTM preference.
- Enforced anti-ping-pong hysteresis margin and minimum dwell-time guard with emergency-RSSI bypass.
- Implemented IEEE 802.11r FT mobility-domain key hierarchy (`MobilityDomain`, `derive_pmk_r0`, `derive_pmk_r1`, `derive_ft_ptk` per IEEE 802.11-2020 §12.7.1.7.3–5).
- Added `HotspotBeaconIeBuilder` and `parse_ie_list` generating SSID, WPA3-SAE/FT-SAE RSN (MFPC+MFPR), Mobility Domain (`0x36`), BSS Load (`0x0B`), 802.11k RRM (`0x46`), and 802.11v Extended Capabilities (`0x7F`) IEs.

### 3. Crate Exports (`crates/sex-wifi/src/lib.rs`)
- Enabled `extern crate alloc;` in `#![no_std]` crate root and exported `pub mod wpa3_sae;` and `pub mod fast_roam_80211r;`.

---

## Verification

- `cargo test --locked -p sex-wifi`: **97 passed, 0 failed, 0 warnings**
  - `lib` unit tests: **10 passed** (5 in `wpa3_sae`, 5 in `fast_roam_80211r`)
  - `tests/ax.rs`: **9 passed**
  - `tests/driver.rs`: **57 passed**
  - `tests/popover.rs`: **9 passed**
  - `tests/status.rs`: **2 passed**
  - `tests/vectors.rs`: **10 passed**
