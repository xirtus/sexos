// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_http::h2_h3_mux::{
    hpack_decode_headers, hpack_encode_headers, hpack_static_get, hpack_static_lookup,
    ConnectionId, H2ErrorCode, H2Frame, H2FrameHeader, H2Mux, H2StreamPriority, H3Session,
    H3TransportParams, H3ZeroRttTicket, NetworkInterface, DEFAULT_MAX_FRAME_SIZE,
    SETTINGS_ENABLE_PUSH, SETTINGS_HEADER_TABLE_SIZE, SETTINGS_INITIAL_WINDOW_SIZE,
    SETTINGS_MAX_CONCURRENT_STREAMS, SETTINGS_MAX_FRAME_SIZE, SETTINGS_MAX_HEADER_LIST_SIZE,
};
use sex_http::h3::frame::H3Frame;
use sex_http::h3::qpack::{decode_field_section, encode_field_section};
use sex_http::h3::quic::{PacketHeader, QuicFrame};
use sex_http::h3::{parse_alt_svc, varint};

const MAX_INPUT_LEN: usize = 8192;

const INTERFACES: [NetworkInterface; 4] = [
    NetworkInterface::Wifi,
    NetworkInterface::Ethernet,
    NetworkInterface::Cellular,
    NetworkInterface::Loopback,
];

const SETTING_IDS: [u16; 6] = [
    SETTINGS_HEADER_TABLE_SIZE,
    SETTINGS_ENABLE_PUSH,
    SETTINGS_MAX_CONCURRENT_STREAMS,
    SETTINGS_INITIAL_WINDOW_SIZE,
    SETTINGS_MAX_FRAME_SIZE,
    SETTINGS_MAX_HEADER_LIST_SIZE,
];

fn read_u16_be(data: &[u8], off: usize) -> u16 {
    let b0 = data.get(off).copied().unwrap_or(0);
    let b1 = data.get(off + 1).copied().unwrap_or(0);
    u16::from_be_bytes([b0, b1])
}

fn read_u32_be(data: &[u8], off: usize) -> u32 {
    let mut buf = [0u8; 4];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    u32::from_be_bytes(buf)
}

fn read_u64_be(data: &[u8], off: usize) -> u64 {
    let mut buf = [0u8; 8];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(off + i).copied().unwrap_or(0);
    }
    u64::from_be_bytes(buf)
}

fn fuzz_h2_frames_and_hpack(data: &[u8]) {
    // 1. Raw HTTP/2 frame header decode & encode round-trip.
    if let Ok(hdr) = H2FrameHeader::decode(data) {
        if let Ok(encoded) = hdr.encode() {
            let decoded = H2FrameHeader::decode(&encoded).expect("valid encoded H2FrameHeader");
            assert_eq!(hdr, decoded);
        }
    }

    // 2. Streaming HTTP/2 frame decode over arbitrary bytes with varying max frame sizes.
    let max_frame_size = match data[0] % 4 {
        0 => DEFAULT_MAX_FRAME_SIZE,
        1 => 64,
        2 => 1024,
        _ => 32_768,
    };
    let mut offset = 0usize;
    let mut steps = 0usize;
    while offset < data.len() && steps < 64 {
        steps += 1;
        match H2Frame::decode(&data[offset..], max_frame_size) {
            Ok((frame, consumed)) => {
                assert!(consumed >= 9 && offset + consumed <= data.len());
                let mut reencoded = Vec::new();
                if frame.encode(&mut reencoded).is_ok() {
                    let (reparsed, used) =
                        H2Frame::decode(&reencoded, max_frame_size.max(frame.payload.len()))
                            .expect("re-encoded H2Frame must decode");
                    assert_eq!(used, reencoded.len());
                    assert_eq!(reparsed, frame);
                }
                offset += consumed;
            }
            Err(_) => break,
        }
    }

    // 3. HPACK header block decoding (both h2_h3_mux HPACK and h2::hpack::Decoder).
    if let Ok(headers) = hpack_decode_headers(data) {
        let pairs: Vec<(&str, &str)> = headers
            .iter()
            .take(64)
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let mut encoded = Vec::new();
        hpack_encode_headers(&pairs, &mut encoded);
        let reparsed = hpack_decode_headers(&encoded).expect("re-encoded HPACK must decode");
        assert_eq!(reparsed.len(), pairs.len());
        for ((k, v), (ek, ev)) in reparsed.iter().zip(pairs.iter()) {
            assert_eq!(k.as_str(), *ek);
            assert_eq!(v.as_str(), *ev);
        }
    }

    let _ = hpack_static_get(data[0]);
    if let Ok(s) = core::str::from_utf8(&data[..data.len().min(64)]) {
        let _ = hpack_static_lookup(s, s);
    }

    let mut legacy_hpack = sex_http::h2::hpack::Decoder::new(4096, 65_536);
    let _ = legacy_hpack.decode(data);

    // 4. Feed raw bytes into both client and server H2Mux instances.
    let mut client = H2Mux::new_client();
    let mut server = H2Mux::new_server();
    let _ = client.receive_bytes(data);
    while client.pop_event().is_some() {}
    while client.poll_tx_frame().is_some() {}

    let _ = server.receive_bytes(data);
    while server.pop_event().is_some() {}
    while server.poll_tx_frame().is_some() {}

    // 5. Byte-driven H2Mux state-machine choreography (client <-> server).
    let mut c = H2Mux::new_client();
    let mut s = H2Mux::new_server();
    c.set_wdrr_quantum_unit((i64::from(data[0]) % 256).max(1));

    let mut cursor = 0usize;
    let mut ops = 0usize;
    let mut open_streams: Vec<u32> = Vec::new();
    while cursor < data.len() && ops < 48 {
        ops += 1;
        let op = data[cursor] % 10;
        cursor += 1;
        match op {
            0 => {
                let end_stream = (data.get(cursor).copied().unwrap_or(0) & 1) != 0;
                let weight = u16::from(data.get(cursor + 1).copied().unwrap_or(16)).saturating_add(1);
                let dep = read_u32_be(data, cursor + 2) & 0x7fff_ffff;
                let excl = (data.get(cursor + 6).copied().unwrap_or(0) & 1) != 0;
                let prio = H2StreamPriority::new(weight, dep, excl);
                if let Ok(sid) = c.open_stream(
                    &[(":method", "GET"), (":path", "/"), (":scheme", "https")],
                    weight,
                    end_stream,
                ) {
                    let _ = c.set_stream_priority(sid, prio);
                    open_streams.push(sid);
                }
                cursor = cursor.saturating_add(7);
            }
            1 => {
                if let Some(&sid) = open_streams.get(usize::from(data.get(cursor).copied().unwrap_or(0)) % open_streams.len().max(1)) {
                    let len = usize::from(data.get(cursor + 1).copied().unwrap_or(0)) % 128;
                    let end = (data.get(cursor + 2).copied().unwrap_or(0) & 1) != 0;
                    let start = (cursor + 3).min(data.len());
                    let end_idx = (start + len).min(data.len());
                    let _ = c.send_data(sid, &data[start..end_idx], end);
                    cursor = end_idx;
                }
            }
            2 => {
                let sid = open_streams
                    .first()
                    .copied()
                    .unwrap_or_else(|| read_u32_be(data, cursor));
                let dep_word = read_u32_be(data, cursor + 4);
                let wire_w = data.get(cursor + 8).copied().unwrap_or(15);
                let prio = H2StreamPriority::from_wire(dep_word, wire_w);
                let _ = prio.wire_weight();
                let _ = c.set_stream_priority(sid, prio);
                cursor = cursor.saturating_add(9);
            }
            3 => {
                let id = SETTING_IDS[usize::from(data.get(cursor).copied().unwrap_or(0)) % SETTING_IDS.len()];
                let val = read_u32_be(data, cursor + 1);
                c.send_settings(&[(id, val)]);
                cursor = cursor.saturating_add(5);
            }
            4 => {
                let mut opaque = [0u8; 8];
                for (i, slot) in opaque.iter_mut().enumerate() {
                    *slot = data.get(cursor + i).copied().unwrap_or(0);
                }
                c.send_ping(opaque);
                cursor = cursor.saturating_add(8);
            }
            5 => {
                let sid = open_streams
                    .last()
                    .copied()
                    .unwrap_or_else(|| read_u32_be(data, cursor));
                let code = H2ErrorCode::from_u32(read_u32_be(data, cursor + 4));
                let _ = c.send_rst_stream(sid, code);
                cursor = cursor.saturating_add(8);
            }
            6 => {
                let last_sid = read_u32_be(data, cursor) & 0x7fff_ffff;
                let code = H2ErrorCode::from_u32(read_u32_be(data, cursor + 4));
                let dbg_end = (cursor + 12).min(data.len());
                let dbg_start = (cursor + 8).min(dbg_end);
                c.send_goaway(last_sid, code, &data[dbg_start..dbg_end]);
                cursor = dbg_end;
            }
            7 => {
                let sid = open_streams.first().copied().unwrap_or(0);
                let bytes = read_u32_be(data, cursor);
                let _ = s.ack_recv(sid, bytes);
                cursor = cursor.saturating_add(4);
            }
            8 => {
                let mut pumped = 0usize;
                while pumped < 16 {
                    let Some(wire) = c.poll_tx_bytes() else { break };
                    let _ = s.receive_bytes(&wire);
                    pumped += 1;
                }
                while s.pop_event().is_some() {}
            }
            _ => {
                let mut pumped = 0usize;
                while pumped < 16 {
                    let Some(wire) = s.poll_tx_bytes() else { break };
                    let _ = c.receive_bytes(&wire);
                    pumped += 1;
                }
                while c.pop_event().is_some() {}
            }
        }
    }

    let _ = (
        c.conn_send_window(),
        c.conn_recv_window(),
        c.peer_max_frame_size(),
        c.is_client(),
        s.is_client(),
    );
    if let Some(&sid) = open_streams.first() {
        let _ = (
            c.stream_send_window(sid),
            c.stream_recv_window(sid),
            c.stream_state(sid),
            c.stream_priority(sid),
        );
    }
}

fn fuzz_quic_h3_and_migration(data: &[u8]) {
    // 1. QUIC RFC 9000 variable-length integer decoding & round-trip.
    let mut off = 0usize;
    let mut count = 0usize;
    while off < data.len() && count < 64 {
        count += 1;
        match varint::decode(&data[off..]) {
            Ok((val, used)) => {
                assert!(matches!(used, 1 | 2 | 4 | 8));
                assert!(off + used <= data.len());
                let mut out = Vec::new();
                let written = varint::encode(val, &mut out).expect("decoded varint must re-encode");
                assert_eq!(written, out.len());
                let (reparsed, used2) =
                    varint::decode(&out).expect("re-encoded varint must decode");
                assert_eq!(reparsed, val);
                assert_eq!(used2, written);
                off += used;
            }
            Err(_) => break,
        }
    }

    // 2. HTTP/3 frame decoding & round-trip (RFC 9114).
    let mut off = 0usize;
    let mut count = 0usize;
    while off < data.len() && count < 32 {
        count += 1;
        match H3Frame::decode(&data[off..]) {
            Ok((frame, used)) => {
                assert!(used > 0 && off + used <= data.len());
                let mut out = Vec::new();
                if frame.encode(&mut out).is_ok() {
                    let (reparsed, used2) =
                        H3Frame::decode(&out).expect("re-encoded H3Frame must decode");
                    assert_eq!(used2, out.len());
                    assert_eq!(reparsed, frame);
                }
                off += used;
            }
            Err(_) => break,
        }
    }

    // 3. QUIC packet header & transport frame decoding (RFC 9000).
    let short_dcid_len = usize::from(data[0]) % 24;
    if let Ok((hdr, used)) = PacketHeader::decode(data, short_dcid_len) {
        assert!(used <= data.len());
        let mut out = Vec::new();
        if hdr.encode(&mut out).is_ok() {
            let expected_short = match &hdr {
                PacketHeader::Short { dcid, .. } => dcid.len(),
                PacketHeader::Long { .. } => short_dcid_len,
            };
            let (reparsed, used2) = PacketHeader::decode(&out, expected_short)
                .expect("re-encoded PacketHeader must decode");
            assert_eq!(used2, out.len());
            assert_eq!(reparsed, hdr);
        }
    }

    let mut off = 0usize;
    let mut count = 0usize;
    while off < data.len() && count < 32 {
        count += 1;
        match QuicFrame::decode(&data[off..]) {
            Ok((frame, used)) => {
                assert!(used > 0 && off + used <= data.len());
                let mut out = Vec::new();
                if frame.encode(&mut out).is_ok() {
                    let _ = QuicFrame::decode(&out);
                }
                off += used;
            }
            Err(_) => break,
        }
    }

    // 4. QPACK field section & Alt-Svc header parsing.
    if let Ok(headers) = decode_field_section(data) {
        let pairs: Vec<(&[u8], &[u8])> = headers
            .iter()
            .take(64)
            .map(|(k, v)| (k.as_slice(), v.as_slice()))
            .collect();
        let mut out = Vec::new();
        encode_field_section(&pairs, &mut out);
        let _ = decode_field_section(&out);
    }
    let _ = parse_alt_svc(data);

    // 5. ConnectionId validation & H3Session 0-RTT + CID rotation + path migration + OOO stream reassembly.
    let cid_len = usize::from(data[0]) % 24;
    let cid_slice = &data[..cid_len.min(data.len())];
    let mut reset_token = [0u8; 16];
    for (i, slot) in reset_token.iter_mut().enumerate() {
        *slot = data.get(1 + i).copied().unwrap_or(0);
    }
    let _ = ConnectionId::new(cid_slice, read_u64_be(data, 17), reset_token);

    let init_cid = ConnectionId::new(&[0x11, 0x22, 0x33, 0x44], 0, reset_token)
        .expect("valid 4-byte initial CID");
    let init_iface = INTERFACES[usize::from(data[0]) % INTERFACES.len()];

    let use_zero_rtt = (data[0] & 0x80) != 0;
    let mut session = if use_zero_rtt {
        let ticket = H3ZeroRttTicket {
            ticket_id: data[..data.len().min(16)].to_vec(),
            server_name: String::from("fuzz.example"),
            alpn: String::from("h3"),
            max_early_data: u64::from(read_u16_be(data, 1)),
            issued_at_ms: u64::from(read_u16_be(data, 3)),
            lifetime_ms: u64::from(read_u16_be(data, 5)),
            transport_params: H3TransportParams::default(),
        };
        let now_ms = u64::from(read_u16_be(data, 7));
        H3Session::new_with_zero_rtt(ticket, now_ms, init_cid, init_iface)
            .unwrap_or_else(|_| H3Session::new(init_cid, init_iface))
    } else {
        H3Session::new(init_cid, init_iface)
    };

    let mut cursor = 1usize;
    let mut ops = 0usize;
    let mut now_ms = 1_000u64;
    let mut next_cid_seq = 1u64;
    let mut streams: Vec<u64> = Vec::new();

    while cursor < data.len() && ops < 48 {
        ops += 1;
        let op = data[cursor] % 12;
        cursor += 1;
        now_ms = now_ms.saturating_add(u64::from(data.get(cursor).copied().unwrap_or(1)));

        match op {
            0 => {
                let len = (usize::from(data.get(cursor).copied().unwrap_or(4)) % 20).max(1);
                let start = (cursor + 1).min(data.len());
                let end = (start + len).min(data.len());
                if start < end {
                    if let Ok(cid) = ConnectionId::new(&data[start..end], next_cid_seq, reset_token)
                    {
                        next_cid_seq += 1;
                        session.add_spare_cid(cid);
                    }
                }
                cursor = end;
            }
            1 => {
                let target =
                    INTERFACES[usize::from(data.get(cursor).copied().unwrap_or(0)) % INTERFACES.len()];
                let mut challenge = [0u8; 8];
                for (i, slot) in challenge.iter_mut().enumerate() {
                    *slot = data.get(cursor + 1 + i).copied().unwrap_or(0);
                }
                if let Ok(action) = session.migrate_network(target, challenge, now_ms) {
                    // Test mismatched response first, then matching response half the time.
                    let mut wrong = action.path_challenge;
                    wrong[0] ^= 0xff;
                    let _ = session.on_path_response(wrong);
                    if (data.get(cursor + 9).copied().unwrap_or(0) & 1) != 0 {
                        let _ = session.on_path_response(action.path_challenge);
                    }
                }
                let _ = session.take_retired_cids();
                cursor = cursor.saturating_add(10);
            }
            2 => {
                let mut resp = [0u8; 8];
                for (i, slot) in resp.iter_mut().enumerate() {
                    *slot = data.get(cursor + i).copied().unwrap_or(0);
                }
                let _ = session.on_path_response(resp);
                cursor = cursor.saturating_add(8);
            }
            3 => {
                let sid = session.open_bidi_stream();
                streams.push(sid);
            }
            4 => {
                let sid = streams.first().copied().unwrap_or(0);
                let len = usize::from(data.get(cursor).copied().unwrap_or(0)) % 64;
                let fin = (data.get(cursor + 1).copied().unwrap_or(0) & 1) != 0;
                let start = (cursor + 2).min(data.len());
                let end = (start + len).min(data.len());
                let _ = session.send_stream_data(sid, &data[start..end], fin, now_ms);
                cursor = end;
            }
            5 => {
                session.complete_handshake();
            }
            6 => {
                let _ = session.on_zero_rtt_accepted();
            }
            7 => {
                let _ = session.on_zero_rtt_rejected();
            }
            8 => {
                let pn = u64::from(read_u16_be(data, cursor));
                if (data.get(cursor + 2).copied().unwrap_or(0) & 1) == 0 {
                    session.on_packet_ack(pn);
                } else {
                    session.on_packet_lost(pn);
                }
                cursor = cursor.saturating_add(3);
            }
            9 => {
                let pto = u64::from(read_u16_be(data, cursor));
                let _ = session.detect_loss_timeout(now_ms, pto);
                let _ = session.pending_retransmits();
                let _ = session.poll_retransmit(now_ms);
                cursor = cursor.saturating_add(2);
            }
            10 => {
                let sid = u64::from(data.get(cursor).copied().unwrap_or(0) % 4) * 4;
                let stream_off = u64::from(read_u16_be(data, cursor + 1) % 256);
                let len = usize::from(data.get(cursor + 3).copied().unwrap_or(0)) % 48;
                let fin = (data.get(cursor + 4).copied().unwrap_or(0) & 1) != 0;
                let start = (cursor + 5).min(data.len());
                let end = (start + len).min(data.len());
                let _ = session.recv_stream_frame(sid, stream_off, &data[start..end], fin);
                let _ = session.take_stream_delivered(sid);
                let _ = session.is_stream_fin(sid);
                let _ = session.stream_ooo_count(sid);
                cursor = end;
            }
            _ => {
                let ticket = H3ZeroRttTicket {
                    ticket_id: vec![0xaa, 0xbb],
                    server_name: String::from("fuzz.example"),
                    alpn: String::from("h3"),
                    max_early_data: 4096,
                    issued_at_ms: now_ms,
                    lifetime_ms: 60_000,
                    transport_params: H3TransportParams::default(),
                };
                session.issue_ticket(ticket);
                let _ = session.latest_ticket();
            }
        }
    }

    let _ = (
        session.zero_rtt_state(),
        session.is_handshake_complete(),
        session.active_interface(),
        session.active_cid(),
        session.path_state(),
        session.stats(),
        session.spare_cid_count(),
    );
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    fuzz_h2_frames_and_hpack(data);
    fuzz_quic_h3_and_migration(data);
});
