// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_wg::{blake2s, public_key, tai64n, Tunnel};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    let priv_a = [0x11u8; 32];
    let priv_b = [0x22u8; 32];
    let pub_b = public_key(&priv_b);
    let psk = if data[0] & 1 == 0 { Some([0x33u8; 32]) } else { None };

    let mut fresh_state = 0x55u8;
    let mut fresh = |out: &mut [u8]| {
        for b in out.iter_mut() {
            fresh_state = fresh_state.wrapping_mul(31).wrapping_add(17);
            *b = fresh_state;
        }
    };

    // 1. Responder tunnel receiving arbitrary WireGuard UDP packets (init/response/cookie/data).
    let mut responder = Tunnel::new(priv_a, pub_b, psk);
    let _ = responder.receive(1000, data, &mut fresh);
    let _ = responder.cookie_reply(data, &[0x44u8; 32], b"192.0.2.1:51820", [0x55u8; 24]);
    let _ = responder.tick(10_000);

    // 2. Initiator tunnel after handshake initiation receiving arbitrary replies/cookies/transport.
    let mut initiator = Tunnel::new(priv_a, pub_b, psk);
    let _ = initiator.initiate(1000, [0x66u8; 32], 1, tai64n(1_780_000_000, 0));
    let _ = initiator.receive(1050, data, &mut fresh);
    for chunk in data.split(|&b| b == 0x7E).take(8) {
        if !chunk.is_empty() {
            let _ = initiator.receive(1100, chunk, &mut fresh);
        }
    }
    let _ = initiator.tick(15_000);

    // 3. BLAKE2s primitives on arbitrary data.
    let _ = blake2s::hash(&[data]);
    let _ = blake2s::mac(&pub_b, data);
});
