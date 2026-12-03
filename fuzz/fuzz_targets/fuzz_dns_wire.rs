// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_net::dns_secure::{Lookup, Mode, PRESETS};
use sex_net::dns_wire;

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 8192 {
        return;
    }

    // 1. DNS wire name encoder on arbitrary host bytes + query encoding round-trip.
    let mut wire_name = [0u8; 255];
    let host_slice = &data[..data.len().min(260)];
    if let Some(name_len) = dns_wire::encode_name(host_slice, &mut wire_name) {
        let mut qbuf = [0u8; dns_wire::MAX_BYTES];
        let _ = dns_wire::query_name(0x1234, &wire_name[..name_len], &mut qbuf);
        let _ = dns_wire::query_type(0x1235, &wire_name[..name_len], dns_wire::AAAA, &mut qbuf);
    }

    // 2. Strict DNS wire response parser (A & AAAA, compression pointers, CNAME chains, SOA/NS).
    let pkt = &data[..data.len().min(dns_wire::MAX_BYTES + 16)];
    let pkt_id = if pkt.len() >= 2 {
        u16::from_be_bytes([pkt[0], pkt[1]])
    } else {
        1
    };
    let expected_id = if pkt_id == 0 { 1 } else { pkt_id };

    let _ = dns_wire::parse(expected_id, pkt);

    let mut example_wire = [0u8; 255];
    let example_len = dns_wire::encode_name(b"example.org", &mut example_wire).unwrap_or(0);
    if example_len > 0 {
        let _ = dns_wire::parse_name(expected_id, &example_wire[..example_len], pkt);
        let _ = dns_wire::parse_type(expected_id, &example_wire[..example_len], dns_wire::A, pkt);
        let _ =
            dns_wire::parse_type(expected_id, &example_wire[..example_len], dns_wire::AAAA, pkt);
    }

    // 3. DNS-over-TLS (RFC 7858) and DNS-over-HTTPS (RFC 8484) framing & reply parser.
    let six = (data[0] & 1) != 0;
    let modes: [Mode; 2] = [PRESETS[0].1, PRESETS[0].2];
    for mode in modes {
        if let Ok(mut lookup) = Lookup::new(mode, b"example.org", six, expected_id | 1) {
            let _ = lookup.request();
            let mut offset = 0usize;
            for _ in 0..8 {
                if offset >= data.len() {
                    break;
                }
                let step = ((data[offset] as usize) % 64) + 1;
                let end = (offset + step).min(data.len());
                if lookup.receive(&data[offset..end]).is_err() {
                    break;
                }
                offset = end;
            }
        }
    }
});
