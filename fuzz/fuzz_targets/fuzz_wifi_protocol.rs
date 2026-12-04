// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_wifi::ba;
use sex_wifi::ccmp;
use sex_wifi::eapol::{self, Akm, Supplicant};
use sex_wifi::ieee80211;
use sex_wifi::rsna;
use sex_wifi::sae::{self, Sae};
use sex_wifi::ucode::{self, Firmware};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    let me = [0x02, 0x11, 0x22, 0x33, 0x44, 0x55];
    let bssid = [0x02, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE];

    // 1. IEEE 802.11 management/beacon/RSN/IE/Block-Ack frame parsers.
    let _ = ieee80211::parse_rsn(data);
    for _ in ieee80211::elements(data).take(64) {}
    let _ = ieee80211::parse_bss(data);
    let _ = ieee80211::parse_auth(data);
    let _ = ieee80211::parse_assoc_response(data);
    let _ = ieee80211::parse_disconnect(data);
    let _ = rsna::eapol_of(data, &me, &bssid);
    let _ = ba::parse_addba_request(data);
    let _ = ba::parse_delba(data);

    // 2. EAPOL-Key 4-way handshake parser and supplicant state machine.
    let _ = eapol::parse(data);
    let akm = if data[0] & 1 == 0 { Akm::Psk } else { Akm::Sae };
    let mut rsn_buf = [0u8; 32];
    let rsn_len = ieee80211::own_rsn(akm == Akm::Sae, &mut rsn_buf);
    let mut sup = Supplicant::new(
        akm,
        [0x42u8; 32],
        bssid,
        me,
        [0x24u8; 32],
        &rsn_buf[..rsn_len],
        &rsn_buf[..rsn_len],
    );
    let mut reply = [0u8; 512];
    let _ = sup.receive(data, &mut reply);

    // 3. WPA3-SAE commit/confirm frame validation.
    let pt = sae::derive_pt(b"SexOS-Fuzz", b"passphrase1234", None);
    let pwe = sae::pwe_from_pt(&pt, &me, &bssid);
    if let Some(mut sae_sm) = Sae::new(pwe, &[0x13u8; 32], &[0x37u8; 32]) {
        let _ = sae_sm.commit();
        let _ = sae_sm.process_commit(data);
        let _ = sae_sm.check_confirm(data);
    }

    // 4. CCMP header & frame decryption.
    let _ = ccmp::parse_ccmp_header(data);
    if data.len() >= 24 && data.len() <= 2048 {
        let mut frame = data.to_vec();
        let _ = ccmp::decrypt_frame(&[0x5Au8; 16], &mut frame, 24);
    }

    // 5. Intel Wi-Fi ucode / PNVM TLV firmware parser.
    let _ = Firmware::parse(data);
    let _ = ucode::pnvm_select(data, [0, 0, 0], 0x37, 0x01);
});
