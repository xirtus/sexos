// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_tls::open::{ClientCache, Session, Stage};

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    // 1. Open-web TLS 1.2 / 1.3 unbuffered client state machine against arbitrary server wire bytes.
    let mut seed = [0x5Au8; 32];
    for (i, b) in data.iter().take(32).enumerate() {
        seed[i] ^= *b;
    }
    let cache = ClientCache::new();
    let alpn: &[&[u8]] = if data[0] & 1 == 0 {
        &[b"h2", b"http/1.1"]
    } else {
        &[b"http/1.1"]
    };
    if let Ok(mut session) = Session::start_with_cache(
        "example.com",
        &mut seed,
        1_780_000_000,
        alpn,
        &cache,
    ) {
        let mut wire_out = [0u8; 2048];
        let mut plain_out = [0u8; 2048];

        // Drain initial ClientHello.
        let _ = session.poll();
        let _ = session.take_wire(&mut wire_out);

        // Feed untrusted wire bytes in chunks so both record framing and fragmented records are hit.
        let mut offset = 0usize;
        for _ in 0..16 {
            if offset >= data.len() {
                break;
            }
            let room = session.wire_room();
            if room == 0 {
                break;
            }
            let step = ((data[offset] as usize) + 1).min(room).min(data.len() - offset);
            session.offer_wire(&data[offset..offset + step]);
            offset += step;

            let stage = session.poll();
            let _ = session.take_wire(&mut wire_out);
            let _ = session.receive(&mut plain_out);
            if matches!(stage, Stage::Failed(_) | Stage::Finished) {
                break;
            }
        }
        session.peer_closed();
        let _ = session.poll();
        let _ = session.receive(&mut plain_out);
        let _ = session.agreed();
        let _ = session.alpn();
    }
});
