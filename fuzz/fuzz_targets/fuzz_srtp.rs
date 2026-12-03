// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_srtp::{rtp_header_len, Context, Profile, ReplayWindow};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    // 1. RTP header length parser on raw untrusted datagrams.
    let _ = rtp_header_len(data);

    // 2. SRTP/SRTCP unprotect and protect across supported profiles.
    let profiles = [
        Profile::Aes128CmHmacSha1_80,
        Profile::Aes128CmHmacSha1_32,
        Profile::AeadAes128Gcm,
    ];
    let profile = profiles[(data[0] as usize) % profiles.len()];
    let key = [0x42u8; 32];
    let salt = [0x24u8; 16];
    let payload = &data[1..];

    if let Ok(mut ctx) = Context::new(
        profile,
        &key[..profile.key_len()],
        &salt[..profile.salt_len()],
    ) {
        let _ = ctx.unprotect_rtp(payload);
        let _ = ctx.unprotect_rtcp(payload);
        if let Ok(protected) = ctx.protect_rtp(payload) {
            if let Ok(mut rx) = Context::new(
                profile,
                &key[..profile.key_len()],
                &salt[..profile.salt_len()],
            ) {
                let _ = rx.unprotect_rtp(&protected);
            }
        }
        if let Ok(protected) = ctx.protect_rtcp(payload) {
            if let Ok(mut rx) = Context::new(
                profile,
                &key[..profile.key_len()],
                &salt[..profile.salt_len()],
            ) {
                let _ = rx.unprotect_rtcp(&protected);
            }
        }
    }

    // 3. ReplayWindow sequence checks.
    let mut rw = ReplayWindow::default();
    for chunk in payload.chunks_exact(2).take(32) {
        let idx = u16::from_be_bytes([chunk[0], chunk[1]]) as u64;
        if rw.check(idx) {
            rw.accept(idx);
        }
    }
});
