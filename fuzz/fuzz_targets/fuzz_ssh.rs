// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_ssh::keys::{self, Ed25519};
use sex_ssh::wire::Reader;
use sex_ssh::{Auth, Client, Event, Run};

fn det_rng(seed: u64) -> Box<dyn FnMut(&mut [u8])> {
    let mut s = seed | 1;
    Box::new(move |out: &mut [u8]| {
        for b in out.iter_mut() {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            *b = (s & 0xFF) as u8;
        }
    })
}

fn drive_client(bytes: &[u8]) {
    let key = Ed25519::from_seed([0x77; 32]);
    let mut client = Client::new(
        "fuzz",
        vec![Auth::Ed25519(key), Auth::Password(String::from("secret"))],
        Some(Run::Exec(String::from("id"))),
        det_rng(0xCAFE_BABE),
    );
    let _ = client.output();

    // Feed in chunks to exercise partial-packet buffering and state transitions.
    let mut offset = 0usize;
    let chunk_size = (bytes.len() / 4).max(32).min(512);
    while offset < bytes.len() {
        let end = (offset + chunk_size).min(bytes.len());
        if client.receive(&bytes[offset..end]).is_err() {
            break;
        }
        let _ = client.output();
        while let Some(ev) = client.event() {
            if matches!(ev, Event::HostKey { .. }) {
                let _ = client.accept_host_key();
                let _ = client.output();
            }
        }
        offset = end;
    }
    let _ = client.server_version();
    let _ = client.closed();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }

    // 1. Wire reader primitives
    let mut r = Reader::new(data);
    let _ = r.byte();
    let _ = r.bool();
    let _ = r.u32();
    let _ = r.string();
    let _ = r.mpint();

    // 2. Host key verification & OpenSSH key parser
    let _ = keys::fingerprint(data);
    if let Ok(s) = core::str::from_utf8(data) {
        let _ = keys::unbase64(s);
        let _ = Ed25519::from_openssh(s);
    }
    let third = data.len() / 3;
    if third > 0 {
        let (blob, rest) = data.split_at(third);
        let (sig, h) = rest.split_at(third);
        for alg in [
            "ssh-ed25519",
            "ecdsa-sha2-nistp256",
            "rsa-sha2-256",
            "rsa-sha2-512",
        ] {
            let _ = keys::verify_host(alg, blob, sig, h);
        }
    }

    // 3. SSH client state machine: raw server stream
    drive_client(data);

    // 4. SSH client state machine: pre-prefixed with valid server version banner so
    //    binary packet framing, KEXINIT, KEX_ECDH_REPLY, NEWKEYS are immediately reached.
    if !data.starts_with(b"SSH-") {
        let mut with_banner = Vec::with_capacity(16 + data.len());
        with_banner.extend_from_slice(b"SSH-2.0-Fuzz\r\n");
        with_banner.extend_from_slice(data);
        drive_client(&with_banner);
    }
});
