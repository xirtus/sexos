// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../servers/sexnet/src/wireguard_fast.rs"]
mod wireguard_fast;

#[allow(dead_code)]
#[path = "../../servers/sexnet/src/doh_doq.rs"]
mod doh_doq;

#[allow(dead_code)]
#[path = "../../servers/sexnet/src/qos_shaper.rs"]
mod qos_shaper;

#[allow(dead_code)]
#[path = "../../servers/sexnet/src/net_pipeline.rs"]
mod net_pipeline;

use doh_doq::{
    base64url_decode, base64url_encode, decode_doh_request, decode_doh_response,
    decode_doq_message, encode_doh_get, encode_doh_post, encode_doh_response, encode_doq_message,
    restore_dns_message_id, zero_dns_message_id, DoqStreamParser, UpstreamProtocol,
    UpstreamResolverState, UpstreamServer, DOH_DEFAULT_PORT, DOQ_DEFAULT_PORT, MIN_DNS_MESSAGE_LEN,
};
use net_pipeline::{EgressFrame, SexNetPipeline};
use qos_shaper::{
    isqrt_u32, CoDelState, PacketMeta, QosClassifier, QosShaper, TokenBucket, TrafficClass,
};
use wireguard_fast::{
    AllowedIp, ReplayDecision, ReplayWindow, SessionKeyState, SessionKeypair, TransportHeader,
    WgEndpoint, WgIpAddr, WgPeer, WgPeerTable, REJECT_AFTER_MESSAGES, WG_AEAD_TAG_LEN, WG_KEY_LEN,
    WG_MSG_TYPE_TRANSPORT, WG_TRANSPORT_HEADER_LEN,
};

const MAX_INPUT_LEN: usize = 8192;

struct ByteCursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn next_u8(&mut self) -> u8 {
        if self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            b
        } else {
            0
        }
    }

    fn next_bool(&mut self) -> bool {
        (self.next_u8() & 1) != 0
    }

    fn next_u16(&mut self) -> u16 {
        u16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_array<const N: usize>(&mut self) -> [u8; N] {
        let mut arr = [0u8; N];
        for b in &mut arr {
            *b = self.next_u8();
        }
        arr
    }

    fn next_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
    }

    fn next_ip(&mut self) -> WgIpAddr {
        if self.next_bool() {
            WgIpAddr::V4(self.next_array::<4>())
        } else {
            WgIpAddr::V6(self.next_array::<16>())
        }
    }

    fn next_endpoint(&mut self) -> WgEndpoint {
        WgEndpoint {
            addr: self.next_ip(),
            port: self.next_u16(),
        }
    }

    fn next_packet_meta(&mut self) -> PacketMeta {
        PacketMeta {
            dscp: self.next_u8(),
            protocol: self.next_u8(),
            src_port: self.next_u16(),
            dst_port: self.next_u16(),
            len: 1 + ((self.next_u16() as u32) % 2048),
            is_x9: self.next_bool(),
        }
    }
}

fn fuzz_wireguard_fast(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-bytes Type-4 header & packet decode (must never panic).
    let _ = TransportHeader::decode(raw);
    let _ = TransportHeader::decode_packet(raw);

    // 2. ReplayWindow stress: duplicates, out-of-order, jumps >= 256, near REJECT_AFTER_MESSAGES.
    let mut rw = ReplayWindow::new();
    let rw_ops = 1 + (cur.next_u8() as usize % 32);
    for _ in 0..rw_ops {
        let ctr = match cur.next_u8() % 6 {
            0 => cur.next_u8() as u64,
            1 => cur.next_u16() as u64,
            2 => REJECT_AFTER_MESSAGES.saturating_sub((cur.next_u8() as u64) % 4),
            3 => REJECT_AFTER_MESSAGES.saturating_add((cur.next_u8() as u64) % 4),
            4 => rw.highest().unwrap_or(0).saturating_sub(cur.next_u16() as u64),
            _ => rw.highest().unwrap_or(0).saturating_add((cur.next_u16() as u64) % 512),
        };
        let pre = rw.check(ctr);
        let post = rw.check_and_update(ctr);
        assert_eq!(pre, post);
        if post == ReplayDecision::Accept {
            assert_eq!(rw.check(ctr), ReplayDecision::Duplicate);
        }
    }
    rw.reset();
    assert_eq!(rw.highest(), None);

    // 3. AllowedIPs LPM + WgPeerTable + SessionKeyState + PeerTimers.
    let mut table = WgPeerTable::new();
    let mut now_ms = cur.next_u32() as u64;
    let peer_count = 1 + (cur.next_u8() as usize % 4);
    for i in 0..peer_count {
        let pid = (i as u32) + 1;
        let mut peer = WgPeer::new(
            pid,
            cur.next_array::<WG_KEY_LEN>(),
            Some(cur.next_endpoint()),
            (cur.next_u16() as u32) % 30_000,
        );
        let prefix_count = 1 + (cur.next_u8() as usize % 4);
        for _ in 0..prefix_count {
            let ip = cur.next_ip();
            let plen = cur.next_u8() % 136; // Intentionally includes invalid prefix lengths.
            if let Ok(allowed) = AllowedIp::new(ip, plen) {
                let _ = allowed.matches(cur.next_ip());
                let _ = peer.add_allowed_ip(allowed);
            }
        }
        let kp_cur = SessionKeypair::new(
            100 + pid,
            200 + pid,
            cur.next_array::<WG_KEY_LEN>(),
            cur.next_array::<WG_KEY_LEN>(),
            now_ms,
            true,
        );
        peer.keys.install_initiator(kp_cur);
        if cur.next_bool() {
            let kp_next = SessionKeypair::new(
                300 + pid,
                400 + pid,
                cur.next_array::<WG_KEY_LEN>(),
                cur.next_array::<WG_KEY_LEN>(),
                now_ms,
                false,
            );
            peer.keys.install_responder_next(kp_next);
        }
        let _ = table.add_peer(peer);
    }

    // Exercise LPM outbound routing, prepare_outbound, forged inbound packets, and timer polls.
    let ops = 1 + (cur.next_u8() as usize % 20);
    for _ in 0..ops {
        now_ms = now_ms.saturating_add((cur.next_u16() as u64) % 40_000);
        match cur.next_u8() % 5 {
            0 => {
                let dst = cur.next_ip();
                let _ = table.route_outbound(dst);
                let _ = table.prepare_outbound(dst, (cur.next_u16() as usize) % 1500, now_ms);
            }
            1 => {
                // Feed raw bytes directly into process_inbound.
                let _ = table.process_inbound(
                    raw,
                    now_ms,
                    Some(cur.next_endpoint()),
                    if cur.next_bool() {
                        Some(cur.next_ip())
                    } else {
                        None
                    },
                );
            }
            2 => {
                // Forge a valid Type-4 header targeting an active receiver_index.
                let target_idx = match cur.next_u8() % 3 {
                    0 => 101 + ((cur.next_u8() as u32) % (peer_count as u32)),
                    1 => 301 + ((cur.next_u8() as u32) % (peer_count as u32)),
                    _ => cur.next_u32(),
                };
                let hdr = TransportHeader {
                    receiver_index: target_idx,
                    counter: cur.next_u16() as u64,
                };
                let body_len = WG_AEAD_TAG_LEN + ((cur.next_u8() as usize) % 64);
                let body = cur.next_bytes(body_len);
                if let Ok(pkt) = hdr.encode_packet(&body) {
                    let _ = table.process_inbound(&pkt, now_ms, Some(cur.next_endpoint()), None);
                }
            }
            3 => {
                let _ = table.poll_all_timers(now_ms);
            }
            _ => {
                let mut ks = SessionKeyState::new();
                ks.install_responder_next(SessionKeypair::new(
                    1,
                    2,
                    cur.next_array::<WG_KEY_LEN>(),
                    cur.next_array::<WG_KEY_LEN>(),
                    now_ms,
                    false,
                ));
                let _ = ks.promote_next();
                let _ = ks.needs_rekey(now_ms.saturating_add(150_000));
                let _ = ks.expire_stale(now_ms.saturating_add(200_000));
            }
        }
    }
    let _ = table.remove_peer(1);
}

fn fuzz_doh_doq(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-bytes decoding (must never panic).
    let _ = decode_doh_request(raw);
    let _ = decode_doh_response(raw);
    let _ = decode_doq_message(raw);
    if let Ok(s) = core::str::from_utf8(raw) {
        let _ = base64url_decode(s);
    }

    // 2. Incremental DoqStreamParser fed fragmented chunks of arbitrary bytes.
    let mut parser = DoqStreamParser::new();
    let mut off = 0usize;
    let slice = &raw[..raw.len().min(512)];
    while off < slice.len() {
        let step = 1 + ((cur.next_u8() as usize) % 16);
        let end = (off + step).min(slice.len());
        parser.push(&slice[off..end]);
        let _ = parser.next_message();
        off = end;
    }
    let _ = parser.buffered_len();

    // 3. Forge chunked DoH response around arbitrary bytes to stress chunked body decoder.
    let mut chunked_http = Vec::from(
        b"HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nTransfer-Encoding: chunked\r\nCache-Control: max-age=60\r\n\r\n"
            .as_slice(),
    );
    chunked_http.extend_from_slice(&raw[..raw.len().min(256)]);
    let _ = decode_doh_response(&chunked_http);

    // 4. Structured round-trips for base64url, DoH GET/POST, DoH response, and DoQ.
    let dns_len = MIN_DNS_MESSAGE_LEN + ((cur.next_u8() as usize) % 96);
    let mut dns_wire = cur.next_bytes(dns_len);
    let b64 = base64url_encode(&dns_wire);
    let b64_dec = base64url_decode(&b64).expect("valid base64url must decode");
    assert_eq!(b64_dec, dns_wire);

    if let Ok(get_req) = encode_doh_get("dns.example", "/dns-query", &dns_wire) {
        let dec = decode_doh_request(&get_req).expect("encoded DoH GET must decode");
        assert_eq!(dec.dns_wire, dns_wire);
    }
    if let Ok(post_req) = encode_doh_post("dns.example", "/dns-query", &dns_wire) {
        let dec = decode_doh_request(&post_req).expect("encoded DoH POST must decode");
        assert_eq!(dec.dns_wire, dns_wire);
    }
    if let Ok(resp) = encode_doh_response(200, &dns_wire, Some(cur.next_u16() as u32)) {
        let dec = decode_doh_response(&resp).expect("encoded DoH response must decode");
        assert_eq!(dec.dns_wire, dns_wire);
    }

    let orig_id = zero_dns_message_id(&mut dns_wire).expect("len >= 12");
    if let Ok(doq_framed) = encode_doq_message(&dns_wire) {
        let (mut dec_msg, consumed) =
            decode_doq_message(&doq_framed).expect("encoded DoQ must decode");
        assert_eq!(consumed, doq_framed.len());
        restore_dns_message_id(&mut dec_msg, orig_id).expect("restore id");
        assert_eq!(u16::from_be_bytes([dec_msg[0], dec_msg[1]]), orig_id);
    }

    // 5. UpstreamResolverState failover & circuit breaker.
    let mut resolver = UpstreamResolverState::new();
    resolver.add_server(UpstreamServer::new(
        1,
        "doq.example",
        "/dns-query",
        DOQ_DEFAULT_PORT,
        UpstreamProtocol::DoQ,
        0,
    ));
    resolver.add_server(UpstreamServer::new(
        2,
        "doh.example",
        "/dns-query",
        DOH_DEFAULT_PORT,
        UpstreamProtocol::DoHPost,
        1,
    ));
    resolver.add_server(UpstreamServer::new(
        3,
        "doh-get.example",
        "/dns-query",
        DOH_DEFAULT_PORT,
        UpstreamProtocol::DoHGet,
        2,
    ));
    let mut now_ms = cur.next_u32() as u64;
    for _ in 0..(1 + (cur.next_u8() as usize % 12)) {
        now_ms = now_ms.saturating_add((cur.next_u16() as u64) % 10_000);
        let idx = (cur.next_u8() as usize) % 3;
        if cur.next_bool() {
            resolver.record_success(idx, cur.next_u32() % 500_000);
        } else {
            resolver.record_failure(idx, now_ms);
        }
        let _ = resolver.failover_order(now_ms);
        let _ = resolver.select_upstream(now_ms);
    }
}

fn fuzz_qos_shaper(cur: &mut ByteCursor<'_>) {
    let mut cls = QosClassifier::new();
    cls.add_port_rule(cur.next_u8(), cur.next_u16(), TrafficClass::from_index(cur.next_u8() as usize % 4));
    let _ = cls.classify(&cur.next_packet_meta());

    // TokenBucket edge cases (unlimited and rate-limited).
    let rate = if cur.next_bool() {
        0
    } else {
        1 + ((cur.next_u32() as u64) % 10_000_000)
    };
    let burst = 64 + ((cur.next_u16() as u64) % 16_384);
    let mut now_us = cur.next_u32() as u64;
    let mut tb = TokenBucket::new(rate, burst, now_us);
    for _ in 0..8 {
        now_us = now_us.saturating_add((cur.next_u16() as u64) % 50_000);
        let need = 1 + ((cur.next_u16() as u64) % 2048);
        let _ = tb.wait_time_us(need, now_us);
        let _ = tb.try_consume(need, now_us);
    }

    // CoDel + isqrt_u32 edge cases.
    let _ = isqrt_u32(cur.next_u32());
    let mut codel = CoDelState::new(
        1 + ((cur.next_u16() as u64) % 20_000),
        1 + ((cur.next_u32() as u64) % 200_000),
        (cur.next_u16() as usize) % 2048,
    );
    for _ in 0..10 {
        now_us = now_us.saturating_add((cur.next_u16() as u64) % 50_000);
        let _ = codel.should_drop(
            cur.next_u32() as u64 % 500_000,
            cur.next_u16() as usize,
            now_us,
        );
    }

    // QosShaper DRR + strict priority + CoDel.
    let mut shaper = QosShaper::new(rate, burst, now_us);
    shaper.hi_prio_burst_limit = cur.next_u8() as u32 % 8;
    shaper.set_quantum(TrafficClass::Bulk, cur.next_u16() as u32);
    shaper.set_quantum(TrafficClass::Background, cur.next_u16() as u32);
    shaper.set_codel(TrafficClass::Bulk, cur.next_bool(), codel);

    let ops = 1 + (cur.next_u8() as usize % 32);
    for _ in 0..ops {
        now_us = now_us.saturating_add((cur.next_u16() as u64) % 30_000);
        match cur.next_u8() % 3 {
            0 => {
                let meta = cur.next_packet_meta();
                let plen = (cur.next_u8() as usize) % 64;
                let payload = cur.next_bytes(plen);
                let _ = shaper.enqueue(&meta, payload, now_us);
            }
            1 => {
                let _ = shaper.dequeue(now_us);
            }
            _ => {
                let c = TrafficClass::from_index((cur.next_u8() as usize) % 4);
                let _ = shaper.drain_class_with_codel(c, now_us);
            }
        }
    }
    let _ = (
        shaper.total_queued_packets(),
        shaper.class_queued_packets(TrafficClass::Bulk),
        shaper.stats(TrafficClass::Realtime),
        shaper.egress_bucket().tokens(),
    );
}

fn fuzz_net_pipeline(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let rate = if cur.next_bool() {
        0
    } else {
        10_000 + ((cur.next_u32() as u64) % 5_000_000)
    };
    let burst = 2048 + ((cur.next_u16() as u64) % 16_384);
    let mut now_us = (cur.next_u32() as u64).saturating_mul(1000);
    let mut pipe = SexNetPipeline::new(rate, burst, now_us);

    // Register 2 WireGuard peers (one IPv4 /16, one IPv6 /48).
    let mut p1 = WgPeer::new(
        1,
        cur.next_array::<WG_KEY_LEN>(),
        Some(cur.next_endpoint()),
        15_000,
    );
    let _ = p1.add_allowed_ip(AllowedIp::new(WgIpAddr::v4(10, 42, 0, 0), 16).unwrap());
    p1.keys.install_initiator(SessionKeypair::new(
        1001,
        2001,
        cur.next_array::<WG_KEY_LEN>(),
        cur.next_array::<WG_KEY_LEN>(),
        now_us / 1000,
        true,
    ));
    let _ = pipe.add_wg_peer(p1);

    let mut p2 = WgPeer::new(
        2,
        cur.next_array::<WG_KEY_LEN>(),
        Some(cur.next_endpoint()),
        0,
    );
    let _ = p2.add_allowed_ip(
        AllowedIp::new(
            WgIpAddr::v6([0xfd, 0x00, 0x00, 0x42, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]),
            32,
        )
        .unwrap(),
    );
    p2.keys.install_initiator(SessionKeypair::new(
        1002,
        2002,
        cur.next_array::<WG_KEY_LEN>(),
        cur.next_array::<WG_KEY_LEN>(),
        now_us / 1000,
        true,
    ));
    let _ = pipe.add_wg_peer(p2);

    // Register DoQ + DoH upstreams.
    pipe.add_dns_upstream(UpstreamServer::new(
        1,
        "doq.sexos.test",
        "/dns-query",
        DOQ_DEFAULT_PORT,
        UpstreamProtocol::DoQ,
        0,
    ));
    pipe.add_dns_upstream(UpstreamServer::new(
        2,
        "doh.sexos.test",
        "/dns-query",
        DOH_DEFAULT_PORT,
        UpstreamProtocol::DoHPost,
        1,
    ));
    pipe.add_dns_upstream(UpstreamServer::new(
        3,
        "doh-get.sexos.test",
        "/dns-query",
        DOH_DEFAULT_PORT,
        UpstreamProtocol::DoHGet,
        2,
    ));

    let ops = 1 + (cur.next_u8() as usize % 20);
    for _ in 0..ops {
        now_us = now_us.saturating_add((cur.next_u16() as u64) % 50_000);
        let now_ms = now_us / 1000;
        match cur.next_u8() % 6 {
            0 => {
                // Egress enqueue targeting either VPN AllowedIPs or direct bypass.
                let dst = match cur.next_u8() % 3 {
                    0 => WgIpAddr::v4(10, 42, cur.next_u8(), cur.next_u8()),
                    1 => WgIpAddr::v6([
                        0xfd,
                        0x00,
                        0x00,
                        0x42,
                        cur.next_u8(),
                        cur.next_u8(),
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        0,
                        1,
                    ]),
                    _ => cur.next_ip(),
                };
                let meta = cur.next_packet_meta();
                let payload_len = (cur.next_u8() as usize) % 64;
                let payload = cur.next_bytes(payload_len);
                let _ = pipe.enqueue_egress(dst, &meta, &payload, now_us);
            }
            1 => {
                // Dequeue egress and optionally loop WG tunnel packet into ingress.
                if let Ok(Some(frame)) = pipe.dequeue_egress(now_us) {
                    if let EgressFrame::WireGuardTunnel { mut wire_packet, .. } = frame {
                        if wire_packet.len() >= WG_TRANSPORT_HEADER_LEN {
                            // Retarget receiver_index from remote (2001/2002) to local (1001/1002).
                            let local_idx = if cur.next_bool() { 1001u32 } else { 1002u32 };
                            wire_packet[4..8].copy_from_slice(&local_idx.to_le_bytes());
                            let inner_meta = cur.next_packet_meta();
                            let _ = pipe.process_wg_ingress(
                                &wire_packet,
                                now_ms,
                                Some(cur.next_endpoint()),
                                None,
                                Some(&inner_meta),
                            );
                        }
                    }
                }
            }
            2 => {
                // Raw or forged WireGuard ingress packet.
                let pkt: Vec<u8> = if cur.next_bool() {
                    raw[..raw.len().min(256)].to_vec()
                } else {
                    let mut forged = vec![WG_MSG_TYPE_TRANSPORT, 0, 0, 0];
                    let idx = if cur.next_bool() { 1001u32 } else { cur.next_u32() };
                    forged.extend_from_slice(&idx.to_le_bytes());
                    forged.extend_from_slice(&(cur.next_u16() as u64).to_le_bytes());
                    let body_len = WG_AEAD_TAG_LEN + ((cur.next_u8() as usize) % 32);
                    forged.extend_from_slice(&cur.next_bytes(body_len));
                    forged
                };
                let src_ip = if cur.next_bool() {
                    Some(cur.next_ip())
                } else {
                    None
                };
                let _ = pipe.process_wg_ingress(&pkt, now_ms, Some(cur.next_endpoint()), src_ip, None);
            }
            3 => {
                // Frame DNS query and feed arbitrary bytes as wire response.
                let q_len = MIN_DNS_MESSAGE_LEN + ((cur.next_u8() as usize) % 48);
                let query = cur.next_bytes(q_len);
                if let Ok(framed) = pipe.frame_dns_query(&query, now_ms) {
                    let _ = pipe.complete_dns_response(
                        &framed,
                        &raw[..raw.len().min(256)],
                        cur.next_u32() % 200_000,
                        now_ms,
                    );
                }
            }
            4 => {
                // DNS failover exchange with mixed failures and valid responses.
                let q_len = MIN_DNS_MESSAGE_LEN + ((cur.next_u8() as usize) % 32);
                let query = cur.next_bytes(q_len);
                let fail_first = cur.next_bool();
                let mut attempt = 0u8;
                let _ = pipe.resolve_dns_with_failover(&query, now_ms, |framed| {
                    attempt = attempt.saturating_add(1);
                    if fail_first && attempt == 1 {
                        return Err(doh_doq::DnsTransportError::HttpStatus(503));
                    }
                    let resp_bytes = match framed.protocol {
                        UpstreamProtocol::DoQ => {
                            let mut ans = query.clone();
                            let _ = zero_dns_message_id(&mut ans);
                            encode_doq_message(&ans)?
                        }
                        UpstreamProtocol::DoHPost | UpstreamProtocol::DoHGet => {
                            encode_doh_response(200, &query, Some(30))?
                        }
                    };
                    Ok((resp_bytes, 12_000))
                });
            }
            _ => {
                pipe.record_dns_failure((cur.next_u8() as usize) % 3, now_ms);
                let _ = pipe.poll_maintenance(now_ms);
            }
        }
    }

    let _ = pipe.stats();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 5 {
        0 => fuzz_wireguard_fast(data, &mut cur),
        1 => fuzz_doh_doq(data, &mut cur),
        2 => fuzz_qos_shaper(&mut cur),
        3 => fuzz_net_pipeline(data, &mut cur),
        _ => {
            fuzz_wireguard_fast(data, &mut cur);
            fuzz_doh_doq(data, &mut cur);
            fuzz_qos_shaper(&mut cur);
            fuzz_net_pipeline(data, &mut cur);
        }
    }
});
