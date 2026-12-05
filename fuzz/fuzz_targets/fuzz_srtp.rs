// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_srtp::{rtp_header_len, Context, Profile, ReplayWindow};

const MASTER_KEY: [u8; 16] = [
    0xE1, 0xF9, 0x7A, 0x0D, 0x3E, 0x01, 0x8B, 0xE0, 0xD6, 0x4F, 0xA3, 0x2C, 0x06, 0xDE, 0x41, 0x39,
];
const MASTER_SALT_14: [u8; 14] = [
    0x0E, 0xC6, 0x75, 0xAD, 0x49, 0x8A, 0xFE, 0xEB, 0xB6, 0x96, 0x0B, 0x3A, 0xAB, 0xE6,
];
const MASTER_SALT_12: [u8; 12] = [
    0x0E, 0xC6, 0x75, 0xAD, 0x49, 0x8A, 0xFE, 0xEB, 0xB6, 0x96, 0x0B, 0x3A,
];

fn exercise_profile(profile: Profile, salt: &[u8], data: &[u8]) {
    let Ok(mut rx) = Context::new(profile, &MASTER_KEY, salt) else {
        return;
    };
    let Ok(mut tx) = Context::new(profile, &MASTER_KEY, salt) else {
        return;
    };

    // 1. Untrusted input directly to unprotect_rtp / unprotect_rtcp.
    let _ = rx.unprotect_rtp(data);
    let _ = rx.unprotect_rtcp(data);

    // 2. Round-trip protect -> unprotect when input is a valid RTP or RTCP packet.
    if let Ok(protected) = tx.protect_rtp(data) {
        let Ok(mut rt_rx) = Context::new(profile, &MASTER_KEY, salt) else {
            return;
        };
        if let Ok(plain) = rt_rx.unprotect_rtp(&protected) {
            debug_assert_eq!(plain, data);
        }
        // Replaying the same packet must be rejected.
        let _ = rt_rx.unprotect_rtp(&protected);
    }
    if let Ok(protected) = tx.protect_rtcp(data) {
        let Ok(mut rt_rx) = Context::new(profile, &MASTER_KEY, salt) else {
            return;
        };
        if let Ok(plain) = rt_rx.unprotect_rtcp(&protected) {
            debug_assert_eq!(plain, data);
        }
        let _ = rt_rx.unprotect_rtcp(&protected);
    }

    // 3. Multi-packet stream (length-prefixed) to exercise ROC estimation and replay window.
    let mut rest = data;
    let mut count = 0usize;
    while rest.len() >= 2 && count < 16 {
        let len = u16::from_be_bytes([rest[0], rest[1]]) as usize;
        rest = &rest[2..];
        if len == 0 || len > rest.len() {
            break;
        }
        let pkt = &rest[..len];
        rest = &rest[len..];
        let _ = rx.unprotect_rtp(pkt);
        let _ = rx.unprotect_rtcp(pkt);
        count += 1;
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }

    let _ = rtp_header_len(data);
    if data.len() >= 2 {
        let _ = Profile::from_id(u16::from_be_bytes([data[0], data[1]]));
    }

    // Exercise key/salt length validation.
    let mid = data.len() / 2;
    let _ = Context::new(Profile::AeadAes128Gcm, &data[..mid], &data[mid..]);

    // Exercise ReplayWindow with fuzzed indices.
    let mut rw = ReplayWindow::default();
    for chunk in data.chunks_exact(8).take(64) {
        let idx = u64::from_be_bytes(chunk.try_into().unwrap());
        if rw.check(idx) {
            rw.accept(idx);
        }
    }

    exercise_profile(Profile::Aes128CmHmacSha1_80, &MASTER_SALT_14, data);
    exercise_profile(Profile::Aes128CmHmacSha1_32, &MASTER_SALT_14, data);
    exercise_profile(Profile::AeadAes128Gcm, &MASTER_SALT_12, data);
});
