// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_tls::open::{ClientCache, Session as OpenSession, Stage};
use sex_tls::{Session, State};
use std::sync::OnceLock;

const FIXED_UTC: u32 = 1_760_000_000;
const CONTROLLED_PROFILE: u32 = 1;

fn shared_cache() -> &'static ClientCache {
    static CACHE: OnceLock<ClientCache> = OnceLock::new();
    CACHE.get_or_init(ClientCache::new)
}

fn drive_controlled_tls(data: &[u8]) {
    let mut seed = [0x42u8; 32];
    let Ok(mut session) = Session::exchange(&mut seed, FIXED_UTC, CONTROLLED_PROFILE) else {
        return;
    };
    let mut scratch = [0u8; 1024];
    for _ in 0..8 {
        let state = session.poll();
        while session.outgoing_len() > 0 {
            let n = session.take_outgoing(&mut scratch);
            if n == 0 {
                break;
            }
        }
        if matches!(state, State::Rejected | State::ExchangeVerified) {
            return;
        }
    }

    let mut offset = 0usize;
    for _ in 0..24 {
        if offset < data.len() {
            let cap = session.incoming_capacity();
            if cap > 0 {
                let take = cap.min(data.len() - offset).min(512);
                let _ = session.offer_incoming(&data[offset..offset + take]);
                offset += take;
            }
        }
        let state = session.poll();
        while session.outgoing_len() > 0 {
            let n = session.take_outgoing(&mut scratch);
            if n == 0 {
                break;
            }
        }
        if matches!(state, State::Rejected | State::ExchangeVerified) {
            break;
        }
        if offset >= data.len() && session.outgoing_len() == 0 {
            // One extra poll to advance any buffered record parser state.
            let _ = session.poll();
            break;
        }
    }
}

fn drive_open_tls(data: &[u8]) {
    let mut seed = [0x24u8; 32];
    let Ok(mut session) = OpenSession::start_with_cache(
        "example.com",
        &mut seed,
        FIXED_UTC,
        &[b"h2", b"http/1.1"],
        shared_cache(),
    ) else {
        return;
    };
    let mut wire_out = [0u8; 2048];
    let mut plain_in = [0u8; 1024];

    // Emit initial ClientHello.
    let _ = session.poll();
    while session.wire_waiting() > 0 {
        if session.take_wire(&mut wire_out) == 0 {
            break;
        }
    }

    let mut offset = 0usize;
    for _ in 0..32 {
        if offset < data.len() {
            let room = session.wire_room();
            if room > 0 {
                let take = room.min(data.len() - offset).min(2048);
                session.offer_wire(&data[offset..offset + take]);
                offset += take;
            }
        } else {
            session.peer_closed();
        }

        let stage = session.poll();
        while session.wire_waiting() > 0 {
            if session.take_wire(&mut wire_out) == 0 {
                break;
            }
        }
        while session.receive(&mut plain_in) > 0 {}

        if matches!(stage, Stage::Finished | Stage::Failed(_)) {
            break;
        }
        if offset >= data.len() && session.drained() {
            break;
        }
    }
    let _ = session.alpn();
    let _ = session.agreed();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 65_536 {
        return;
    }
    drive_controlled_tls(data);
    drive_open_tls(data);
});
