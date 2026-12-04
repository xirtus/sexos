// SPDX-License-Identifier: GPL-3.0-only
//! Hand-written HTTP and network-security test cases for `sex-http`, modelled on WPT
//! (not the upstream WPT suite; no pass-rate figure is claimed).
//!
//! Exercises the real public crate APIs across:
//! - HTTP/2 & HTTP/3 multiplexing, stream priority, flow control windows (`h2_h3_mux`)
//! - RFC 7541 HPACK dynamic table & canonical Huffman codec (`hpack_dynamic`)
//! - RFC 9113/9114 connection coalescing, SAN/IP parity, 421 & isolation (`conn_coalesce`)
//! - RFC 6265bis CookieJar, security prefixes, SameSite, CHIPS & LRU eviction (`cookie_jar`)
//! - WHATWG Server-Sent Events (`SseParser`) & HTTP/3 WebTransport (`sse_webtransport`)

use sex_http::conn_coalesce::{
    san_matches_host, CoalesceDecision, CoalesceProtocol, ConnCoalescer, NoCoalesceReason, Origin,
    ResolvedIp, TlsCertInfo,
};
use sex_http::cookie_jar::{
    CookieError, CookieJar, CookieJarLimits, RequestContext, SameSite, SameSiteContext,
};
use sex_http::h2_h3_mux::{
    ConnectionId, H2ErrorCode, H2Frame, H2FrameType, H2Mux, H2MuxError, H2MuxEvent,
    H2StreamPriority, H2StreamState, H3Session, H3SessionError, H3TransportParams,
    H3ZeroRttState, H3ZeroRttTicket, NetworkInterface, PathValidationState,
    SETTINGS_INITIAL_WINDOW_SIZE,
};
use sex_http::hpack_dynamic::{
    huffman_decode, huffman_encode, DynamicTable, HpackDecoder, HpackEncoder, HpackError,
    IndexingMode,
};
use sex_http::sse_webtransport::{
    SseParser, WebTransportSession, WtCapsule, WtCloseCapsule, WtDatagram, WtError,
    WtSessionState, MAX_CLOSE_REASON_BYTES,
};

// ============================================================================
// 1. HTTP/2 & HTTP/3 Multiplexing, Priority, Flow Control & HPACK Dynamic Table
// ============================================================================

#[test]
fn wpt_h2_multiplexing_weighted_priority_and_dependency() {
    let mut client = H2Mux::new_client();
    let mut server = H2Mux::new_server();
    client.set_wdrr_quantum_unit(64);

    let s_high = client
        .open_stream(
            &[
                (":method", "POST"),
                (":scheme", "https"),
                (":path", "/high"),
            ],
            128,
            false,
        )
        .expect("open high-weight stream");
    let s_low = client
        .open_stream(
            &[
                (":method", "POST"),
                (":scheme", "https"),
                (":path", "/low"),
            ],
            16,
            false,
        )
        .expect("open low-weight stream");

    assert_eq!(s_high, 1);
    assert_eq!(s_low, 3);

    // RFC 9113 / RFC 7540 §5.3.1: self-dependency is a protocol error.
    let err = client.set_stream_priority(s_high, H2StreamPriority::new(64, s_high, false));
    assert_eq!(err, Err(H2MuxError::ProtocolError));

    // Valid reprioritization queues a PRIORITY frame and updates local weight.
    client
        .set_stream_priority(s_low, H2StreamPriority::new(8, s_high, true))
        .expect("valid reprioritization");
    let prio = client.stream_priority(s_low).expect("stream priority exists");
    assert_eq!(prio.weight, 8);
    assert_eq!(prio.dependency, s_high);
    assert!(prio.exclusive);

    // Queue equal payloads on both streams and drain frames to server.
    let payload = vec![0xAB; 4096];
    client
        .send_data(s_high, &payload, true)
        .expect("queue high data");
    client
        .send_data(s_low, &payload, true)
        .expect("queue low data");

    let mut high_bytes_first_three_data = 0usize;
    let mut low_bytes_first_three_data = 0usize;
    let mut data_frames_seen = 0usize;

    while let Some(frame) = client.poll_tx_frame() {
        if frame.header.frame_type == H2FrameType::Data && data_frames_seen < 3 {
            data_frames_seen += 1;
            if frame.header.stream_id == s_high {
                high_bytes_first_three_data += frame.payload.len();
            } else if frame.header.stream_id == s_low {
                low_bytes_first_three_data += frame.payload.len();
            }
        }
        let mut wire = Vec::new();
        frame.encode(&mut wire).expect("encode h2 frame");
        server.receive_bytes(&wire).expect("server receive frame");
    }

    assert!(
        high_bytes_first_three_data > low_bytes_first_three_data,
        "higher-weight stream should receive larger early WDRR share ({} vs {})",
        high_bytes_first_three_data,
        low_bytes_first_three_data
    );

    // Verify server received both streams completely.
    let mut recv_high = Vec::new();
    let mut recv_low = Vec::new();
    let mut headers_seen = 0usize;
    while let Some(ev) = server.pop_event() {
        match ev {
            H2MuxEvent::Headers { .. } => headers_seen += 1,
            H2MuxEvent::Data {
                stream_id, data, ..
            } => {
                if stream_id == s_high {
                    recv_high.extend_from_slice(&data);
                } else if stream_id == s_low {
                    recv_low.extend_from_slice(&data);
                }
            }
            _ => {}
        }
    }
    assert_eq!(headers_seen, 2);
    assert_eq!(recv_high, payload);
    assert_eq!(recv_low, payload);
}

#[test]
fn wpt_h2_flow_control_window_exhaustion_and_window_update() {
    let mut client = H2Mux::new_client();
    let mut server = H2Mux::new_server();

    // Server advertises a tight 512-byte initial stream window.
    server.send_settings(&[(SETTINGS_INITIAL_WINDOW_SIZE, 512)]);
    let settings_wire = server.poll_tx_bytes().expect("server SETTINGS frame");
    client
        .receive_bytes(&settings_wire)
        .expect("client processes SETTINGS");
    // Drain SETTINGS ACK from client.
    let ack_frame = client.poll_tx_frame().expect("client SETTINGS ACK");
    assert_eq!(ack_frame.header.frame_type, H2FrameType::Settings);

    let sid = client
        .open_stream(&[(":method", "POST"), (":path", "/upload")], 16, false)
        .expect("open stream");
    let total_payload = vec![0x5A; 1200];
    client
        .send_data(sid, &total_payload, true)
        .expect("queue 1200 bytes");

    // Drain until flow-control window is exhausted.
    let mut sent_before_update = 0usize;
    while let Some(frame) = client.poll_tx_frame() {
        if frame.header.frame_type == H2FrameType::Data {
            sent_before_update += frame.payload.len();
        }
        server.receive_frame(&frame).expect("server receive");
    }
    assert_eq!(sent_before_update, 512);
    assert_eq!(client.stream_send_window(sid), Some(0));

    // RFC 9113 §6.9: WINDOW_UPDATE with increment 0 must be rejected as ProtocolError.
    let bad_wu = H2Frame::window_update(sid, 0);
    assert_eq!(client.receive_frame(&bad_wu), Err(H2MuxError::ProtocolError));

    // Server acknowledges receipt to emit WINDOW_UPDATE frames.
    server.ack_recv(sid, 1024).expect("server ack_recv");
    while let Some(wu_wire) = server.poll_tx_bytes() {
        client
            .receive_bytes(&wu_wire)
            .expect("client apply WINDOW_UPDATE");
    }
    assert!(client.stream_send_window(sid).unwrap() >= 1024);

    // Remaining 688 bytes should now flush to completion.
    let mut sent_after_update = 0usize;
    while let Some(frame) = client.poll_tx_frame() {
        if frame.header.frame_type == H2FrameType::Data {
            sent_after_update += frame.payload.len();
        }
        server.receive_frame(&frame).expect("server receive");
    }
    assert_eq!(sent_before_update + sent_after_update, total_payload.len());
    assert_eq!(
        client.stream_state(sid),
        Some(H2StreamState::HalfClosedLocal)
    );
}

#[test]
fn wpt_h2_goaway_and_rst_stream_lifecycle() {
    let mut client = H2Mux::new_client();
    let mut server = H2Mux::new_server();

    let sid = client
        .open_stream(&[(":method", "GET"), (":path", "/stream")], 16, false)
        .expect("open stream");
    while let Some(wire) = client.poll_tx_bytes() {
        server.receive_bytes(&wire).expect("server receive headers");
    }

    // Client cancels the stream via RST_STREAM.
    client
        .send_rst_stream(sid, H2ErrorCode::Cancel)
        .expect("send RST_STREAM");
    assert_eq!(client.stream_state(sid), Some(H2StreamState::Closed));
    while let Some(wire) = client.poll_tx_bytes() {
        server.receive_bytes(&wire).expect("server receive RST");
    }
    assert_eq!(server.stream_state(sid), Some(H2StreamState::Closed));

    // Server sends GOAWAY; client must refuse opening any new streams afterwards.
    server.send_goaway(sid, H2ErrorCode::NoError, b"draining");
    let goaway_wire = server.poll_tx_bytes().expect("GOAWAY wire bytes");
    client
        .receive_bytes(&goaway_wire)
        .expect("client receive GOAWAY");

    let mut saw_goaway = false;
    while let Some(ev) = client.pop_event() {
        if let H2MuxEvent::GoAway {
            last_stream_id,
            code,
        } = ev
        {
            assert_eq!(last_stream_id, sid);
            assert_eq!(code, H2ErrorCode::NoError);
            saw_goaway = true;
        }
    }
    assert!(saw_goaway);
    assert_eq!(
        client.open_stream(&[(":method", "GET"), (":path", "/after")], 16, true),
        Err(H2MuxError::GoingAway)
    );
}

#[test]
fn wpt_h3_multiplexing_zero_rtt_loss_recovery_and_migration() {
    let initial_cid = ConnectionId::new(&[0x11, 0x22, 0x33, 0x44], 0, [0xAA; 16])
        .expect("valid initial CID");
    let spare_cid = ConnectionId::new(&[0x55, 0x66, 0x77, 0x88], 1, [0xBB; 16])
        .expect("valid spare CID");

    let ticket = H3ZeroRttTicket {
        ticket_id: vec![0x42, 0x99],
        server_name: String::from("h3.sex-os.example"),
        alpn: String::from("h3"),
        issued_at_ms: 1_000,
        lifetime_ms: 60_000,
        max_early_data: 1024,
        transport_params: H3TransportParams {
            initial_max_data: 65_536,
            initial_max_stream_data_bidi: 32_768,
            initial_max_streams_bidi: 16,
        },
    };

    let mut session = H3Session::new_with_zero_rtt(
        ticket,
        2_000,
        initial_cid,
        NetworkInterface::Wifi,
    )
    .expect("0-RTT session creation");
    session.add_spare_cid(spare_cid);
    assert!(matches!(
        session.zero_rtt_state(),
        H3ZeroRttState::Offered { .. }
    ));

    // Multiplex two independent bidirectional QUIC streams.
    let s0 = session.open_bidi_stream();
    let s4 = session.open_bidi_stream();
    assert_eq!(s0, 0);
    assert_eq!(s4, 4);

    // Send 0-RTT early data on s0, then accept 0-RTT and complete handshake.
    let pn0 = session
        .send_stream_data(s0, b"GET /0rtt", false, 2_010)
        .expect("0-RTT send");
    session.on_zero_rtt_accepted().expect("0-RTT accepted");
    assert_eq!(session.zero_rtt_state(), H3ZeroRttState::Accepted);
    assert!(session.is_handshake_complete());

    // Send 4 more packets so acking the last triggers RFC 9002 packet-threshold loss on pn0.
    let _pn1 = session.send_stream_data(s0, b" part1", false, 2_020).unwrap();
    let _pn2 = session.send_stream_data(s4, b"stream4-a", false, 2_030).unwrap();
    let _pn3 = session.send_stream_data(s4, b"stream4-b", true, 2_040).unwrap();
    let pn4 = session.send_stream_data(s0, b" fin", true, 2_050).unwrap();

    session.on_packet_ack(pn4);
    assert!(session.pending_retransmits() >= 1);
    let (_rtx_pn, chunk) = session
        .poll_retransmit(2_100)
        .expect("retransmit queued for lost packet");
    assert_eq!(chunk.stream_id, s0);
    assert_eq!(chunk.offset, 0);
    assert_eq!(chunk.data, b"GET /0rtt");
    let _ = pn0;

    // Out-of-order stream reassembly on s4.
    session
        .recv_stream_frame(s4, 5, b"WORLD", true)
        .expect("recv out-of-order frame");
    assert_eq!(session.stream_ooo_count(s4), 1);
    assert!(session.take_stream_delivered(s4).is_empty());
    session
        .recv_stream_frame(s4, 0, b"HELLO", false)
        .expect("recv leading frame");
    assert_eq!(session.take_stream_delivered(s4), b"HELLOWORLD");
    assert!(session.is_stream_fin(s4));

    // Connection migration WiFi -> Cellular with CID rotation & PATH_CHALLENGE validation.
    let challenge = [0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04];
    let action = session
        .migrate_network(NetworkInterface::Cellular, challenge, 2_200)
        .expect("migrate WiFi -> Cellular");
    assert_eq!(action.previous_interface, NetworkInterface::Wifi);
    assert_eq!(action.target_interface, NetworkInterface::Cellular);
    assert_eq!(action.retired_cid_seq, 0);
    assert_eq!(session.active_cid().sequence, 1);
    assert_eq!(session.take_retired_cids(), vec![0]);

    // Wrong PATH_RESPONSE must fail; exact challenge validates path.
    assert_eq!(
        session.on_path_response([0x00; 8]),
        Err(H3SessionError::PathChallengeMismatch)
    );
    session
        .on_path_response(challenge)
        .expect("valid PATH_RESPONSE");
    assert_eq!(session.path_state(), PathValidationState::Validated);
    assert_eq!(session.stats().migrations_completed, 1);
}

#[test]
fn wpt_hpack_dynamic_table_encode_decode_huffman_and_eviction() {
    // RFC 7541 Appendix C canonical Huffman vector check.
    let encoded_host = huffman_encode(b"www.example.com");
    assert_eq!(
        encoded_host,
        [0xf1, 0xe3, 0xc2, 0xe5, 0xf2, 0x3a, 0x6b, 0xa0, 0xab, 0x90, 0xf4, 0xff]
    );
    assert_eq!(
        huffman_decode(&encoded_host).expect("decode valid huffman"),
        b"www.example.com"
    );

    // RFC 7541 §5.2 security checks: reject non-1s padding and embedded EOS (30 one-bits).
    assert_eq!(
        huffman_decode(&[0x00]), // '0' is 5 bits (00000), remaining 3 pad bits are 000 != 111
        Err(HpackError::HuffmanInvalidPadding)
    );
    assert_eq!(
        huffman_decode(&[0xff, 0xff, 0xff, 0xff]), // 32 one-bits contains 30-bit EOS
        Err(HpackError::HuffmanEosInData)
    );

    // Stateful dynamic table encode/decode across two requests.
    let mut enc = HpackEncoder::with_defaults();
    let mut dec = HpackDecoder::with_defaults();

    let mut block1 = Vec::new();
    enc.encode_headers(
        &[
            (b":method", b"GET"),
            (b":authority", b"api.sex-os.example"),
            (b"x-trace-id", b"w32-l9-conformance"),
        ],
        &mut block1,
    );
    // Sensitive header must use NeverIndexed so it never enters the dynamic table.
    enc.encode_field(
        b"authorization",
        b"Bearer top-secret-token",
        IndexingMode::NeverIndexed,
        &mut block1,
    );

    let decoded1 = dec.decode(&block1).expect("decode block1");
    assert_eq!(decoded1.len(), 4);
    assert_eq!(
        decoded1[3],
        (b"authorization".to_vec(), b"Bearer top-secret-token".to_vec())
    );
    // Dynamic table should contain :authority and x-trace-id, NOT authorization.
    assert_eq!(enc.dynamic_table().len(), 2);
    assert_eq!(dec.dynamic_table().len(), 2);
    assert!(dec
        .dynamic_table()
        .iter()
        .all(|(n, _)| n != b"authorization"));

    // Second block reuses dynamic table entries -> significantly smaller wire size.
    let mut block2 = Vec::new();
    enc.encode_headers(
        &[
            (b":method", b"GET"),
            (b":authority", b"api.sex-os.example"),
            (b"x-trace-id", b"w32-l9-conformance"),
        ],
        &mut block2,
    );
    assert!(block2.len() < block1.len() / 2);
    let decoded2 = dec.decode(&block2).expect("decode block2");
    assert_eq!(decoded2[1].1, b"api.sex-os.example");
    assert_eq!(decoded2[2].1, b"w32-l9-conformance");

    // Dynamic table size reduction triggers FIFO eviction on both encoder & decoder.
    let single_entry_sz = DynamicTable::entry_size(b"x-trace-id", b"w32-l9-conformance");
    enc.set_max_table_size(single_entry_sz);
    assert_eq!(enc.dynamic_table().len(), 1);
    assert!(enc.dynamic_table().evictions() >= 1);

    let mut block3 = Vec::new();
    enc.encode_headers(&[(b"x-trace-id", b"w32-l9-conformance")], &mut block3);
    let decoded3 = dec.decode(&block3).expect("decode resized block3");
    assert_eq!(decoded3, vec![(b"x-trace-id".to_vec(), b"w32-l9-conformance".to_vec())]);
    assert_eq!(dec.dynamic_table().max_size(), single_entry_sz);

    // Out-of-bounds index and table size update exceeding SETTINGS_HEADER_TABLE_SIZE must fail.
    assert_eq!(dec.decode(&[0x80]), Err(HpackError::InvalidIndex(0)));
    dec.set_protocol_max_size(64);
    // 0x20 | 0x1f followed by continuation encodes size update 128 > 64.
    assert_eq!(
        dec.decode(&[0x3f, 0x61]),
        Err(HpackError::InvalidTableSizeUpdate(128))
    );
}

// ============================================================================
// 2. Connection Coalescing (RFC 9113 §9.1.1 / RFC 9114 §3.3)
// ============================================================================

#[test]
fn wpt_conn_coalesce_san_match_and_ip_parity_required() {
    // Direct SAN matching edge cases (RFC 6125).
    assert!(san_matches_host("*.cdn.example.com", "img.cdn.example.com"));
    assert!(san_matches_host("*.CDN.EXAMPLE.COM.", "js.cdn.example.com."));
    assert!(!san_matches_host("*.cdn.example.com", "cdn.example.com"));
    assert!(!san_matches_host("*.cdn.example.com", "a.b.cdn.example.com"));
    assert!(!san_matches_host("*.com", "example.com"));
    assert!(!san_matches_host("*.1.1.1", "10.1.1.1"));

    let mut coalescer = ConnCoalescer::new();
    let shared_ip = ResolvedIp::v4(203, 0, 113, 10);
    let other_ip = ResolvedIp::v4(203, 0, 113, 99);

    let cert = TlsCertInfo::from_dns_sans(&["app.example.com", "*.cdn.example.com"]);
    coalescer.register_connection(
        100,
        CoalesceProtocol::H2,
        Origin::https("app.example.com", 443),
        shared_ip,
        cert,
    );

    // Primary origin reuses connection directly.
    assert_eq!(
        coalescer.select_connection(
            CoalesceProtocol::H2,
            &Origin::https("app.example.com", 443),
            &[shared_ip],
        ),
        CoalesceDecision::ReusePrimary { conn_id: 100 }
    );

    // Distinct HTTPS origin with matching SAN & shared IP coalesces!
    assert_eq!(
        coalescer.select_connection(
            CoalesceProtocol::H2,
            &Origin::https("static.cdn.example.com", 443),
            &[other_ip, shared_ip],
        ),
        CoalesceDecision::Coalesced { conn_id: 100 }
    );
    assert_eq!(coalescer.telemetry().handshakes_saved, 1);

    // Matching SAN but NO shared IP -> MUST NOT coalesce.
    assert_eq!(
        coalescer.select_connection(
            CoalesceProtocol::H2,
            &Origin::https("video.cdn.example.com", 443),
            &[other_ip],
        ),
        CoalesceDecision::NewConnection {
            reason: NoCoalesceReason::NoSharedIp
        }
    );

    // Shared IP but SAN does not cover origin -> MUST NOT coalesce.
    assert_eq!(
        coalescer.select_connection(
            CoalesceProtocol::H2,
            &Origin::https("evil.attacker.example", 443),
            &[shared_ip],
        ),
        CoalesceDecision::NewConnection {
            reason: NoCoalesceReason::SanMismatch
        }
    );
    assert_eq!(coalescer.telemetry().san_mismatches, 1);

    // Cleartext HTTP origin -> MUST NEVER coalesce cross-origin.
    assert_eq!(
        coalescer.select_connection(
            CoalesceProtocol::H2,
            &Origin::new("http", "static.cdn.example.com", 80),
            &[shared_ip],
        ),
        CoalesceDecision::NewConnection {
            reason: NoCoalesceReason::NotHttps
        }
    );
}

#[test]
fn wpt_conn_coalesce_421_misdirected_and_credential_isolation() {
    let mut coalescer = ConnCoalescer::new();
    let ip = ResolvedIp::v4(198, 51, 100, 7);
    let cert = TlsCertInfo::from_dns_sans(&["a.example.com", "b.example.com"]);

    coalescer.register_connection_with_partition(
        1,
        CoalesceProtocol::H3,
        Origin::https("a.example.com", 443),
        ip,
        cert.clone(),
        10,
    );

    // Different credential partition must remain isolated.
    assert_eq!(
        coalescer.select_connection_with_partition(
            CoalesceProtocol::H3,
            &Origin::https("b.example.com", 443),
            &[ip],
            20,
        ),
        CoalesceDecision::NewConnection {
            reason: NoCoalesceReason::CredentialsIsolated
        }
    );

    // Same partition coalesces initially.
    let origin_b = Origin::https("b.example.com", 443);
    assert_eq!(
        coalescer.select_connection_with_partition(CoalesceProtocol::H3, &origin_b, &[ip], 10),
        CoalesceDecision::Coalesced { conn_id: 1 }
    );

    // Server replies 421 Misdirected Request -> origin_b is blacklisted on conn 1.
    assert!(coalescer.record_misdirected_421(1, &origin_b));
    assert_eq!(coalescer.telemetry().misdirected_421_splits, 1);
    assert_eq!(
        coalescer.select_connection_with_partition(CoalesceProtocol::H3, &origin_b, &[ip], 10),
        CoalesceDecision::NewConnection {
            reason: NoCoalesceReason::MisdirectedBlacklisted
        }
    );

    // mTLS client-cert connection must never coalesce cross-origin.
    let mut mtls_cert = cert;
    mtls_cert.has_client_cert = true;
    coalescer.register_connection_with_partition(
        2,
        CoalesceProtocol::H2,
        Origin::https("a.example.com", 443),
        ip,
        mtls_cert,
        0,
    );
    assert_eq!(
        coalescer.select_connection(CoalesceProtocol::H2, &origin_b, &[ip]),
        CoalesceDecision::NewConnection {
            reason: NoCoalesceReason::CredentialsIsolated
        }
    );

    // Draining connection must not accept new origins.
    assert!(coalescer.mark_draining(1));
    assert_eq!(coalescer.active_count(), 1);
}

// ============================================================================
// 3. RFC 6265bis CookieJar & CHIPS Security Invariants
// ============================================================================

#[test]
fn wpt_cookie_jar_httponly_and_secure_transport_enforcement() {
    let mut jar = CookieJar::new();
    let now = 1_700_000_000;
    let https_ctx = RequestContext::https("bank.example.com", "/", now);
    let http_ctx = RequestContext::http("bank.example.com", "/", now);
    let js_ctx = RequestContext {
        is_http_api: false,
        ..https_ctx
    };

    // Store an HttpOnly + Secure session cookie over HTTPS.
    assert_eq!(
        jar.set_cookie("sid=secret123; Secure; HttpOnly", &https_ctx),
        Ok(true)
    );
    // Visible to HTTPS HTTP requests.
    assert_eq!(jar.cookie_header(&https_ctx).as_deref(), Some("sid=secret123"));
    // Hidden from cleartext HTTP.
    assert_eq!(jar.cookie_header(&http_ctx), None);
    // Hidden from document.cookie (non-HTTP API).
    assert_eq!(jar.cookie_header(&js_ctx), None);

    // Non-HTTP API cannot overwrite an existing HttpOnly cookie or set a new HttpOnly cookie.
    assert_eq!(
        jar.set_cookie("sid=tampered", &js_ctx),
        Err(CookieError::HttpOnlyViolation)
    );
    assert_eq!(
        jar.set_cookie("other=1; HttpOnly", &js_ctx),
        Err(CookieError::HttpOnlyViolation)
    );

    // Cleartext HTTP origin cannot set a Secure cookie or overwrite an existing Secure cookie.
    assert_eq!(
        jar.set_cookie("fresh=1; Secure", &http_ctx),
        Err(CookieError::InsecureOriginRejected)
    );
    assert_eq!(
        jar.set_cookie("sid=downgraded", &http_ctx),
        Err(CookieError::InsecureOriginRejected)
    );
}

#[test]
fn wpt_cookie_jar_samesite_strict_lax_none_matrix() {
    let mut jar = CookieJar::new();
    let now = 1_700_000_000;
    let https_ctx = RequestContext::https("shop.example.com", "/", now);

    // SameSite=None without Secure MUST be rejected.
    assert_eq!(
        jar.set_cookie("cross=1; SameSite=None", &https_ctx),
        Err(CookieError::SameSiteNoneRequiresSecure)
    );

    jar.set_cookie("s_strict=1; Secure; SameSite=Strict", &https_ctx)
        .unwrap();
    jar.set_cookie("s_lax=2; Secure; SameSite=Lax", &https_ctx)
        .unwrap();
    jar.set_cookie("s_none=3; Secure; SameSite=None", &https_ctx)
        .unwrap();

    // Verify parsed SameSite variants.
    assert_eq!(jar.cookies()[0].same_site, SameSite::Strict);
    assert_eq!(jar.cookies()[1].same_site, SameSite::Lax);
    assert_eq!(jar.cookies()[2].same_site, SameSite::None);

    // Same-site request gets all three.
    assert_eq!(
        jar.cookie_header(&https_ctx).as_deref(),
        Some("s_strict=1; s_lax=2; s_none=3")
    );

    // Cross-site top-level safe navigation gets Lax + None, NOT Strict.
    let top_safe = RequestContext {
        same_site: SameSiteContext::CrossSiteTopLevelSafe,
        ..https_ctx
    };
    assert_eq!(
        jar.cookie_header(&top_safe).as_deref(),
        Some("s_lax=2; s_none=3")
    );

    // Cross-site subresource / iframe gets ONLY None.
    let cross = RequestContext {
        same_site: SameSiteContext::CrossSite,
        ..https_ctx
    };
    assert_eq!(jar.cookie_header(&cross).as_deref(), Some("s_none=3"));
}

#[test]
fn wpt_cookie_jar_domain_path_scoping_and_ordering() {
    let mut jar = CookieJar::new();
    let now = 1_700_000_000;
    let ctx_api = RequestContext::https("api.example.com", "/app/v1", now);

    // Cross-domain Domain attribute must be rejected.
    assert_eq!(
        jar.set_cookie("bad=1; Domain=other.com", &ctx_api),
        Err(CookieError::DomainMismatch)
    );

    // Host-only cookie vs domain-scoped cookie.
    jar.set_cookie("hostonly=1; Path=/", &ctx_api).unwrap();
    jar.set_cookie("dom=2; Domain=example.com; Path=/app", &ctx_api)
        .unwrap();
    jar.set_cookie("deep=3; Domain=example.com; Path=/app/v1", &ctx_api)
        .unwrap();

    // RFC 6265 §5.4: longest path first -> deep (/app/v1), dom (/app), hostonly (/).
    assert_eq!(
        jar.cookie_header(&ctx_api).as_deref(),
        Some("deep=3; dom=2; hostonly=1")
    );

    // Subdomain sibling sees domain-scoped cookies, NOT hostonly.
    let ctx_web = RequestContext::https("www.example.com", "/app/page", now);
    assert_eq!(jar.cookie_header(&ctx_web).as_deref(), Some("dom=2"));

    // Path boundary check: `/app` must NOT match `/apple`.
    let ctx_apple = RequestContext::https("www.example.com", "/apple", now);
    assert_eq!(jar.cookie_header(&ctx_apple), None);
}

#[test]
fn wpt_cookie_jar_host_and_secure_prefix_invariants() {
    let mut jar = CookieJar::new();
    let now = 1_700_000_000;
    let https_ctx = RequestContext::https("auth.example.com", "/", now);
    let http_ctx = RequestContext::http("auth.example.com", "/", now);

    // __Secure- requires Secure attribute and HTTPS origin.
    assert_eq!(
        jar.set_cookie("__Secure-tok=abc", &https_ctx),
        Err(CookieError::SecurePrefixViolation)
    );
    assert_eq!(
        jar.set_cookie("__Secure-tok=abc; Secure", &http_ctx),
        Err(CookieError::InsecureOriginRejected)
    );
    assert_eq!(
        jar.set_cookie("__Secure-tok=abc; Secure; Domain=example.com", &https_ctx),
        Ok(true)
    );

    // __Host- requires Secure, HTTPS, NO Domain attribute, and Path=/.
    assert_eq!(
        jar.set_cookie("__Host-id=1; Secure; Domain=auth.example.com; Path=/", &https_ctx),
        Err(CookieError::HostPrefixViolation)
    );
    assert_eq!(
        jar.set_cookie("__Host-id=1; Secure; Path=/sub", &https_ctx),
        Err(CookieError::HostPrefixViolation)
    );
    assert_eq!(
        jar.set_cookie("__Host-id=1; Path=/", &https_ctx),
        Err(CookieError::HostPrefixViolation)
    );
    assert_eq!(
        jar.set_cookie("__Host-id=1; Secure; Path=/", &https_ctx),
        Ok(true)
    );

    // CHIPS Partitioned requires Secure + HTTPS and isolates by top_level_site.
    assert_eq!(
        jar.set_cookie("p=1; Partitioned", &https_ctx),
        Err(CookieError::PartitionedRequiresSecure)
    );
    let site_a = RequestContext {
        top_level_site: Some("https://site-a.example"),
        ..https_ctx
    };
    let site_b = RequestContext {
        top_level_site: Some("https://site-b.example"),
        ..https_ctx
    };
    jar.set_cookie("chip=from_a; Secure; Path=/; Partitioned", &site_a)
        .unwrap();
    assert!(jar
        .cookie_header(&site_a)
        .unwrap()
        .contains("chip=from_a"));
    assert!(!jar
        .cookie_header(&site_b)
        .unwrap_or_default()
        .contains("chip=from_a"));
}

#[test]
fn wpt_cookie_jar_expiry_max_age_and_lru_eviction() {
    let mut jar = CookieJar::with_limits(CookieJarLimits {
        max_cookies_per_origin: 2,
        max_total_cookies: 3,
        max_cookie_bytes: 4096,
    });
    let t0 = 1_700_000_000;
    let ctx_a = RequestContext::https("a.example.com", "/", t0);
    let ctx_b = RequestContext::https("b.example.com", "/", t0);

    // Per-origin LRU cap = 2: inserting 3rd cookie evicts least-recently-used.
    jar.set_cookie("c1=1; Max-Age=60", &ctx_a).unwrap();
    jar.set_cookie("c2=2; Max-Age=60", &ctx_a).unwrap();
    jar.set_cookie("c3=3; Max-Age=60", &ctx_a).unwrap();
    assert_eq!(jar.len(), 2);
    assert_eq!(jar.stats().evicted_per_origin, 1);
    assert_eq!(jar.cookie_header(&ctx_a).as_deref(), Some("c2=2; c3=3"));

    // Global LRU cap = 3: inserting 2 cookies on b.example.com triggers global eviction.
    jar.set_cookie("b1=1; Max-Age=60", &ctx_b).unwrap();
    jar.set_cookie("b2=2; Max-Age=60", &ctx_b).unwrap();
    assert_eq!(jar.len(), 3);
    assert_eq!(jar.stats().evicted_global, 1);

    // Max-Age=0 immediately deletes existing cookie.
    assert_eq!(jar.set_cookie("b1=gone; Max-Age=0", &ctx_b), Ok(false));
    assert_eq!(jar.cookie_header(&ctx_b).as_deref(), Some("b2=2"));

    // Advancing clock past Max-Age purges expired entries.
    let purged = jar.purge_expired(t0 + 61);
    assert_eq!(purged, 2);
    assert!(jar.is_empty());
    assert_eq!(jar.stats().expired_purged, 2);
}

// ============================================================================
// 4. WHATWG Server-Sent Events (EventSource / SSE)
// ============================================================================

#[test]
fn wpt_sse_multiline_data_id_retry_comments_and_line_endings() {
    let mut parser = SseParser::new();

    // Mixed CRLF, CR, LF, comments, multiline data, custom event, id, retry.
    let stream = concat!(
        ": heartbeat comment\r\n",
        ":second comment\n",
        "event: update\r",
        "id: evt-101\r\n",
        "retry: 2500\n",
        "data: line one\r\n",
        "data:  line two (keeps second space)\n",
        "data:\r\n",
        "\r\n",
        // Second event: invalid retry (non-digits) and id containing NUL must be ignored;
        // Last-Event-ID must persist as "evt-101" and event type resets to "message".
        "retry: 100ms\n",
        "id: bad\0id\n",
        "data: second payload\n",
        "\n"
    );

    let events = parser.feed_str(stream);
    assert_eq!(parser.comments_ignored(), 2);
    assert_eq!(parser.retry_ms(), Some(2500));
    assert_eq!(parser.last_event_id(), "evt-101");
    assert_eq!(events.len(), 2);

    assert_eq!(events[0].event, "update");
    assert_eq!(events[0].data, "line one\n line two (keeps second space)\n");
    assert_eq!(events[0].id, "evt-101");
    assert_eq!(events[0].retry, Some(2500));

    assert_eq!(events[1].event, "message");
    assert_eq!(events[1].data, "second payload");
    assert_eq!(events[1].id, "evt-101");
    assert_eq!(events[1].retry, None);
}

#[test]
fn wpt_sse_bom_stripping_split_utf8_and_reconnection_last_event_id() {
    // Reconnecting parser pre-seeded with Last-Event-ID.
    let mut parser = SseParser::with_last_event_id("resume-99");
    assert_eq!(parser.last_event_id(), "resume-99");

    // Stream begins with UTF-8 BOM (EF BB BF) and contains a 4-byte emoji + split CRLF,
    // fed 1 byte at a time to stress incremental BOM, UTF-8, and CRLF state machines.
    let mut raw = vec![0xEF, 0xBB, 0xBF];
    raw.extend_from_slice("data: hello 🚀\r\n\r\ndata: trailing-unterminated".as_bytes());

    let mut dispatched = Vec::new();
    for b in &raw {
        dispatched.extend(parser.feed(core::slice::from_ref(b)));
    }
    // EOF must discard unterminated event block per WHATWG HTML §9.2.6.
    dispatched.extend(parser.finish());

    assert_eq!(dispatched.len(), 1);
    assert_eq!(dispatched[0].event, "message");
    assert_eq!(dispatched[0].data, "hello 🚀");
    assert_eq!(dispatched[0].id, "resume-99");
}

// ============================================================================
// 5. HTTP/3 WebTransport (Streams, Datagrams & Session Close)
// ============================================================================

#[test]
fn wpt_webtransport_bidi_and_uni_streams_with_flow_control() {
    let session_id = 4; // valid client bidi CONNECT stream ID (multiple of 4)
    let mut client = WebTransportSession::new_client(session_id).expect("client wt session");
    let mut server = WebTransportSession::new_server(session_id).expect("server wt session");

    // Tight limits to exercise stream concurrency & flow control credit enforcement.
    client.configure_limits(1, 1, 16, 10, 64, 1200);
    server.configure_limits(1, 1, 64, 64, 64, 1200);

    // Open bidirectional stream (0x41 + session_id).
    let (bi_id, bi_hdr) = client.open_bi_stream().expect("open bidi stream");
    // Second bidi stream hits concurrency limit until credit is granted.
    assert_eq!(client.open_bi_stream(), Err(WtError::StreamLimitReached));
    client.grant_bi_stream_credit(1);

    // Server accepts the bidi stream and rejects mismatched session headers.
    let consumed = server
        .accept_bi_stream(bi_id, &bi_hdr)
        .expect("server accept bidi");
    assert_eq!(consumed, bi_hdr.len());

    let mut other_session = WebTransportSession::new_server(8).expect("other server session");
    assert_eq!(
        other_session.accept_bi_stream(bi_id, &bi_hdr),
        Err(WtError::SessionMismatch {
            expected: 8,
            got: 4
        })
    );

    // Stream credit is 10 bytes, session credit is 16 bytes -> partial write of 10 bytes.
    let written = client
        .write_bi(bi_id, b"0123456789ABCDEF")
        .expect("partial write bounded by stream credit");
    assert_eq!(written, 10);
    assert_eq!(
        client.write_bi(bi_id, b"more"),
        Err(WtError::FlowControlBlocked)
    );

    // Deliver outbound bytes to server and verify echo back.
    let wire_payload = client.bi_stream_mut(bi_id).unwrap().take_outbound();
    assert_eq!(wire_payload, b"0123456789");
    server
        .bi_stream_mut(bi_id)
        .unwrap()
        .on_recv(&wire_payload, true)
        .expect("server recv bidi");
    assert_eq!(
        server.bi_stream_mut(bi_id).unwrap().take_inbound(),
        b"0123456789"
    );

    // Open unidirectional stream (0x54 + session_id), write remaining 6B session credit, FIN.
    let (uni_id, uni_hdr) = client.open_uni_stream().expect("open uni stream");
    assert_eq!(client.open_uni_stream(), Err(WtError::StreamLimitReached));
    server
        .accept_uni_stream(uni_id, &uni_hdr)
        .expect("server accept uni");
    assert_eq!(client.write_uni(uni_id, b"ABCDEFGH"), Ok(6));
    assert_eq!(client.session_send_credit(), 0);
    client.uni_stream_mut(uni_id).unwrap().finish();
    assert_eq!(
        client.write_uni(uni_id, b"X"),
        Err(WtError::FlowControlBlocked)
    );
    client.grant_session_send_credit(64);
    assert_eq!(client.write_uni(uni_id, b"X"), Err(WtError::StreamFinSent));
}

#[test]
fn wpt_webtransport_datagram_mtu_caps_and_session_close() {
    // Session IDs must be multiples of 4.
    assert_eq!(
        WebTransportSession::new_client(5).unwrap_err(),
        WtError::InvalidSessionId(5)
    );

    let mut client = WebTransportSession::new_client(12).expect("client wt session");
    let mut server = WebTransportSession::new_server(12).expect("server wt session");
    client.configure_limits(4, 4, 4096, 1024, 1024, 64);

    // Datagram within MTU round-trips with quarter_stream_id == 12 / 4 == 3.
    assert_eq!(client.quarter_stream_id(), 3);
    let wire_dg = client.send_datagram(&[0x42; 64]).expect("64B datagram fits MTU");
    let decoded_dg = server.recv_datagram(&wire_dg).expect("server recv datagram");
    assert_eq!(decoded_dg.session_id, 12);
    assert_eq!(decoded_dg.quarter_stream_id(), 3);
    assert_eq!(decoded_dg.payload, vec![0x42; 64]);

    // Datagram exceeding MTU cap is rejected.
    assert_eq!(
        client.send_datagram(&[0x42; 65]),
        Err(WtError::DatagramTooLarge { len: 65, max: 64 })
    );

    // Datagram for a different session is rejected with SessionMismatch.
    let foreign_dg = WtDatagram::new(16, b"foreign".to_vec())
        .unwrap()
        .encode()
        .unwrap();
    assert_eq!(
        server.recv_datagram(&foreign_dg),
        Err(WtError::SessionMismatch {
            expected: 12,
            got: 16
        })
    );

    // Graceful drain prevents opening new streams while keeping session alive until close.
    let drain_wire = server.drain().expect("server drain");
    assert_eq!(server.state(), &WtSessionState::Draining);
    let (cap, _) = client.recv_capsule(&drain_wire).expect("client recv drain");
    assert_eq!(cap, WtCapsule::DrainSession);
    assert_eq!(client.open_bi_stream(), Err(WtError::SessionClosed));

    // Close reason > MAX_CLOSE_REASON_BYTES (1024) must be rejected.
    let oversized_reason = "x".repeat(MAX_CLOSE_REASON_BYTES + 1);
    assert_eq!(
        WtCloseCapsule::new(1, &oversized_reason),
        Err(WtError::InvalidCloseCapsule)
    );

    // Close session and propagate CLOSE_WEBTRANSPORT_SESSION capsule to peer.
    let close_wire = client
        .close(0x0102_0304, "normal shutdown")
        .expect("client close");
    assert_eq!(
        client.state(),
        &WtSessionState::Closed {
            error_code: 0x0102_0304,
            reason: String::from("normal shutdown"),
        }
    );
    let (close_cap, consumed) = server.recv_capsule(&close_wire).expect("server recv close");
    assert_eq!(consumed, close_wire.len());
    assert_eq!(
        close_cap,
        WtCapsule::CloseSession(WtCloseCapsule {
            error_code: 0x0102_0304,
            reason: String::from("normal shutdown"),
        })
    );
    assert_eq!(server.send_datagram(b"after-close"), Err(WtError::SessionClosed));
}
