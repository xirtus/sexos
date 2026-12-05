// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_wg::{public_key, tai64n, Tunnel};

const LOCAL_PRIV: [u8; 32] = [0x11; 32];
const PEER_PRIV: [u8; 32] = [0x22; 32];
const PSK: [u8; 32] = [0x33; 32];

fn det_rng(seed: u64) -> impl FnMut(&mut [u8]) {
    let mut s = seed | 1;
    move |out: &mut [u8]| {
        for b in out.iter_mut() {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            *b = (s & 0xFF) as u8;
        }
    }
}

fn drive_tunnel(psk: Option<[u8; 32]>, initiate: bool, data: &[u8]) {
    let peer_pub = public_key(&PEER_PRIV);
    let mut tunnel = Tunnel::new(LOCAL_PRIV, peer_pub, psk);
    let mut rng = det_rng(0xDEAD_BEEF);
    let mut now = 10_000u64;

    if initiate {
        let _ = tunnel.initiate(now, [0x44; 32], 1, tai64n(1_760_000_000, 0));
    }

    // 1. Direct untrusted packet
    let _ = tunnel.receive(now, data, &mut rng);
    let _ = tunnel.cookie_reply(data, &[0x55; 32], b"192.0.2.1:51820", [0x66; 24]);
    let _ = tunnel.tick(now + 5_000);

    // 2. Multi-packet sequence (length-prefixed)
    let mut rest = data;
    let mut count = 0usize;
    while rest.len() >= 2 && count < 16 {
        let len = u16::from_be_bytes([rest[0], rest[1]]) as usize;
        rest = &rest[2..];
        if len == 0 || len > rest.len() {
            break;
        }
        now += 100;
        let _ = tunnel.receive(now, &rest[..len], &mut rng);
        let _ = tunnel.send(now, b"hello");
        let _ = tunnel.tick(now);
        rest = &rest[len..];
        count += 1;
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }
    drive_tunnel(None, false, data);
    drive_tunnel(None, true, data);
    drive_tunnel(Some(PSK), true, data);
});
