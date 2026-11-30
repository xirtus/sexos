// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_wifi::ccmp;
use sex_wifi::eapol::{self, Akm, Supplicant, MAX_FRAME};
use sex_wifi::ieee80211;
use sex_wifi::rsna;
use sex_wifi::sae::{self, Sae};
use std::sync::OnceLock;

const AA: [u8; 6] = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
const SPA: [u8; 6] = [0x02, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE];
const PMK: [u8; 32] = [0x5A; 32];
const SNONCE: [u8; 32] = [0xA5; 32];
const ANONCE: [u8; 32] = [0x3C; 32];

fn cached_sae_pwe() -> &'static p256::AffinePoint {
    static PWE: OnceLock<p256::AffinePoint> = OnceLock::new();
    PWE.get_or_init(|| {
        let pt = sae::derive_pt(b"SexOS-Fuzz", b"correct-horse-battery-staple", None);
        sae::pwe_from_pt(&pt, &AA, &SPA)
    })
}

fn drive_eapol_supplicant(akm: Akm, data: &[u8]) {
    let mut own_rsn = [0u8; 32];
    let rsn_len = ieee80211::own_rsn(matches!(akm, Akm::Sae), &mut own_rsn);
    let rsn = &own_rsn[..rsn_len];

    let mut sup = Supplicant::new(akm, PMK, AA, SPA, SNONCE, rsn, rsn);
    let mut reply = [0u8; MAX_FRAME];

    // Feed raw frame
    let _ = sup.receive(data, &mut reply);

    // Feed length-prefixed multi-frame sequence (e.g. Msg1 -> Msg3 -> Group Msg1)
    let mut sup_multi = Supplicant::new(akm, PMK, AA, SPA, SNONCE, rsn, rsn);
    let mut rest = data;
    let mut count = 0usize;
    while rest.len() >= 2 && count < 8 {
        let len = u16::from_be_bytes([rest[0], rest[1]]) as usize;
        rest = &rest[2..];
        if len == 0 || len > rest.len() {
            break;
        }
        let _ = sup_multi.receive(&rest[..len], &mut reply);
        rest = &rest[len..];
        count += 1;
    }

    // Exercise AP-side Message 2 / Message 4 verifiers
    let _ = eapol::authenticator::check_message2(data, akm, &PMK, &AA, &SPA, &ANONCE);
    let ptk = eapol::derive_ptk(akm, &PMK, &AA, &SPA, &ANONCE, &SNONCE);
    let _ = eapol::authenticator::check_message4(data, akm, &ptk);
}

fn drive_sae(data: &[u8]) {
    let pwe = *cached_sae_pwe();
    let Some(mut sae) = Sae::new(pwe, &[0x12; 32], &[0x34; 32]) else {
        return;
    };
    let _ = sae.commit();
    if sae.process_commit(data).is_ok() {
        let _ = sae.confirm(1);
        let _ = sae.check_confirm(data);
    }

    // If input is large enough to hold commit + confirm, feed both halves.
    if data.len() > sae::COMMIT_LEN {
        if let Some(mut sae2) = Sae::new(pwe, &[0x56; 32], &[0x78; 32]) {
            let (commit_body, confirm_body) = data.split_at(sae::COMMIT_LEN);
            if sae2.process_commit(commit_body).is_ok() {
                let _ = sae2.confirm(1);
                let _ = sae2.check_confirm(confirm_body);
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }

    // 1. EAPOL-Key parser & 4-way/group handshake supplicant (WPA2 PSK + WPA3 SAE)
    let _ = eapol::parse(data);
    drive_eapol_supplicant(Akm::Psk, data);
    drive_eapol_supplicant(Akm::Sae, data);

    // 2. WPA3 SAE commit/confirm parser & state machine
    drive_sae(data);

    // 3. RSNA EAPOL-in-802.11 extractor & 802.11 management/RSN/CCMP parsers
    if let Some(eapol_frame) = rsna::eapol_of(data, &SPA, &AA) {
        let _ = eapol::parse(eapol_frame);
    }
    let _ = ieee80211::parse_rsn(data);
    for _ in ieee80211::elements(data).take(64) {}
    let _ = ieee80211::parse_bss(data);
    if let Some(auth) = ieee80211::parse_auth(data) {
        drive_sae(auth.body);
    }
    let _ = ieee80211::parse_assoc_response(data);
    let _ = ieee80211::parse_disconnect(data);
    if let Some(hlen) = ieee80211::data_header_len(data) {
        let mut eth_out = [0u8; 2048];
        if hlen <= data.len() {
            let _ = ieee80211::to_ethernet(&data[..hlen], &data[hlen..], &mut eth_out);
        }
        let mut copy = data.to_vec();
        let _ = ccmp::decrypt_frame(&[0x99; 16], &mut copy, hlen);
    }
    let _ = ccmp::parse_ccmp_header(data);
});
