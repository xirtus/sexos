// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_dtls::{Certificate, Config, Dtls, Fingerprint, Role};

struct DeterministicRng(u64);

impl DeterministicRng {
    fn new(seed: u8) -> Self {
        Self((seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    fn next_u32_raw(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 32) as u32
    }
}

fn feed_role(role: Role, data: &[u8]) {
    let seed = [0x3Cu8; 32];
    let mut priv_key = [0x11u8; 32];
    priv_key[0] |= 1;
    let cert = match Certificate::from_parts(vec![0x30, 0x00], &priv_key) {
        Some(c) => c,
        None => return,
    };
    let fp = Fingerprint::of(data);
    let mut dtls = Dtls::new(Config::new(role, cert, fp), seed);
    dtls.start(1000);
    while dtls.poll_transmit().is_some() {}

    // Feed datagrams split on 0x7E as well as the whole buffer.
    let _ = dtls.handle_datagram(1010, data);
    while dtls.poll_transmit().is_some() {}
    while dtls.poll_event().is_some() {}

    let mut now = 1020u64;
    for chunk in data.split(|&b| b == 0x7E).take(16) {
        if !chunk.is_empty() {
            let _ = dtls.handle_datagram(now, chunk);
            now += 25;
            while dtls.poll_transmit().is_some() {}
            while dtls.poll_event().is_some() {}
        }
    }
    let _ = dtls.handle_timeout(now + 2000);
    let _ = dtls.srtp_keys();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    let _ = sex_dtls::is_dtls(data[0]);
    let _ = Fingerprint::of(data);
    if let Ok(s) = core::str::from_utf8(data) {
        let _ = Fingerprint::parse_sdp(s);
    }

    // Use a lightweight RNG check to ensure deterministic state.
    let mut rng = DeterministicRng::new(data[0]);
    let _ = rng.next_u32_raw();

    feed_role(Role::Client, data);
    feed_role(Role::Server, data);
});
