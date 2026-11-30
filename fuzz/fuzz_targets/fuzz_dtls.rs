// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use rand_chacha::ChaCha20Rng;
use rand_core::SeedableRng;
use sex_dtls::{public_key, Certificate, Config, Dtls, Fingerprint, Role, SrtpProfile};
use std::sync::OnceLock;

fn cached_certs() -> &'static (Certificate, Certificate) {
    static CERTS: OnceLock<(Certificate, Certificate)> = OnceLock::new();
    CERTS.get_or_init(|| {
        let mut rng_a = ChaCha20Rng::from_seed([0x11; 32]);
        let mut rng_b = ChaCha20Rng::from_seed([0x22; 32]);
        (Certificate::generate(&mut rng_a), Certificate::generate(&mut rng_b))
    })
}

fn split_datagrams(data: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut rest = data;
    while rest.len() >= 2 && out.len() < 16 {
        let len = u16::from_be_bytes([rest[0], rest[1]]) as usize;
        rest = &rest[2..];
        if len == 0 || len > rest.len() {
            break;
        }
        out.push(&rest[..len]);
        rest = &rest[len..];
    }
    out
}

fn drive_dtls(role: Role, hello_verify: bool, data: &[u8]) {
    let (client_cert, server_cert) = cached_certs();
    let (local, remote_fp) = match role {
        Role::Client => (client_cert.clone(), server_cert.fingerprint()),
        Role::Server => (server_cert.clone(), client_cert.fingerprint()),
    };
    let mut cfg = Config::new(role, local, remote_fp);
    cfg.hello_verify = hello_verify;
    cfg.srtp_profiles = vec![
        SrtpProfile::AeadAes128Gcm,
        SrtpProfile::Aes128CmHmacSha1_80,
        SrtpProfile::Aes128CmHmacSha1_32,
    ];

    let mut dtls = Dtls::new(cfg, [0x5Au8; 32]);
    let mut now_ms = 1_000u64;
    dtls.start(now_ms);
    while dtls.poll_transmit().is_some() {}

    // 1. Feed the raw input as a single datagram.
    let _ = dtls.handle_datagram(now_ms, data);
    while dtls.poll_transmit().is_some() {}
    while dtls.poll_event().is_some() {}

    // 2. Also feed length-prefixed multi-datagram flight sequences.
    let mut dtls_multi = {
        let (local, remote_fp) = match role {
            Role::Client => (client_cert.clone(), server_cert.fingerprint()),
            Role::Server => (server_cert.clone(), client_cert.fingerprint()),
        };
        let mut c = Config::new(role, local, remote_fp);
        c.hello_verify = hello_verify;
        Dtls::new(c, [0xA5u8; 32])
    };
    dtls_multi.start(now_ms);
    while dtls_multi.poll_transmit().is_some() {}

    for dgram in split_datagrams(data) {
        now_ms += 50;
        let _ = dtls_multi.handle_datagram(now_ms, dgram);
        while dtls_multi.poll_transmit().is_some() {}
        while dtls_multi.poll_event().is_some() {}
        if let Some(t) = dtls_multi.poll_timeout() {
            let _ = dtls_multi.handle_timeout(t);
            while dtls_multi.poll_transmit().is_some() {}
        }
    }
    let _ = dtls_multi.export_keying_material(b"EXTRACTOR-dtls_srtp", 60);
    let _ = dtls_multi.srtp_keys();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }

    let _ = sex_dtls::is_dtls(data[0]);
    let _ = Fingerprint::of(data);
    let _ = public_key(data);
    if data.len() >= 32 {
        let _ = Certificate::from_parts(data[32..].to_vec(), &data[..32]);
    }
    if let Ok(s) = core::str::from_utf8(data) {
        if let Some(fp) = Fingerprint::parse_sdp(s) {
            let _ = fp.to_sdp();
        }
    }

    drive_dtls(Role::Client, false, data);
    drive_dtls(Role::Server, false, data);
    drive_dtls(Role::Server, true, data);
});
