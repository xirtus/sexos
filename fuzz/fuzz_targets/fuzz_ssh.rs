// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_ssh::keys::{self, Ed25519};
use sex_ssh::wire::Reader;
use sex_ssh::{Auth, Client, Event, Run};

fn deterministic_rng(seed: u8) -> Box<dyn FnMut(&mut [u8])> {
    let mut state = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    Box::new(move |out: &mut [u8]| {
        for b in out.iter_mut() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *b = (state & 0xFF) as u8;
        }
    })
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    // 1. SSH client protocol state machine (banner, binary packet framing, KEX, host key, auth).
    let key = Ed25519::from_seed([0x2Au8; 32]);
    let auth = vec![Auth::Ed25519(key), Auth::Password("fuzz".into())];
    let mut client = Client::new(
        "fuzzuser",
        auth,
        Some(Run::Exec("id".into())),
        deterministic_rng(data[0]),
    );
    let _ = client.output();

    // Feed raw bytes directly and also prefixed with a valid SSH-2.0 banner to reach KEX quickly.
    let _ = client.receive(data);
    while let Some(ev) = client.event() {
        if matches!(ev, Event::HostKey { .. }) {
            let _ = client.accept_host_key();
        }
    }
    let _ = client.output();

    let mut banner_client = Client::new(
        "fuzzuser",
        vec![Auth::Password("fuzz".into())],
        None,
        deterministic_rng(data[0].wrapping_add(1)),
    );
    let _ = banner_client.output();
    let _ = banner_client.receive(b"SSH-2.0-OpenSSH_9.6\r\n");
    let _ = banner_client.receive(data);
    while let Some(ev) = banner_client.event() {
        if matches!(ev, Event::HostKey { .. }) {
            let _ = banner_client.accept_host_key();
        }
    }

    // 2. Wire reader primitives.
    let mut r = Reader::new(data);
    let _ = r.byte();
    let _ = r.bool();
    let _ = r.u32();
    let _ = r.string();
    let _ = r.mpint();

    // 3. Host key verification & OpenSSH private key / base64 parsing.
    let _ = keys::fingerprint(data);
    if data.len() >= 4 {
        let mid = data.len() / 2;
        for alg in ["ssh-ed25519", "ecdsa-sha2-nistp256", "rsa-sha2-256", "rsa-sha2-512"] {
            let _ = keys::verify_host(alg, &data[..mid], &data[mid..], b"exchange-hash");
        }
    }
    if let Ok(text) = core::str::from_utf8(data) {
        let _ = keys::unbase64(text);
        let _ = Ed25519::from_openssh(text);
    }
});
