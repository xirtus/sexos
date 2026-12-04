// SPDX-License-Identifier: GPL-3.0-only
//! Unified SexNet packet & encrypted DNS pipeline wiring together:
//! - Egress: [`QosClassifier`] -> [`QosShaper`] (strict-priority Realtime/Interactive,
//!   DRR + CoDel for Bulk/Background) -> optional [`WgPeerTable`] AllowedIPs
//!   Type-4 WireGuard tunnel encapsulation.
//! - Ingress: WireGuard [`ReplayWindow`] anti-replay validation -> peer lookup ->
//!   inner packet dispatch.
//! - DNS: [`UpstreamResolverState`] failover framing queries over RFC 8484 DoH
//!   or RFC 9250 DoQ with circuit-breaker health tracking.
//! - Telemetry: [`NetPipelineStats`] accounting across all stages.
//!
//! `#![no_std]` + `alloc`, integer-only (no floating-point instructions).

extern crate alloc;

use alloc::vec::Vec;

#[path = "kaleidoscope_transport.rs"]
pub mod kaleidoscope_transport;

#[path = "hotswap_state.rs"]
pub mod hotswap_state;

#[cfg(not(test))]
use super::{doh_doq, qos_shaper, wireguard_fast};

#[cfg(test)]
#[path = "wireguard_fast.rs"]
#[allow(dead_code)]
pub mod wireguard_fast;
#[cfg(test)]
#[path = "doh_doq.rs"]
#[allow(dead_code)]
pub mod doh_doq;
#[cfg(test)]
#[path = "qos_shaper.rs"]
#[allow(dead_code)]
pub mod qos_shaper;

use doh_doq::{
    decode_doh_response, decode_doq_message, encode_doh_get, encode_doh_post, encode_doq_message,
    restore_dns_message_id, zero_dns_message_id, DnsTransportError, UpstreamProtocol,
    UpstreamResolverState, UpstreamServer,
};
use qos_shaper::{PacketMeta, QosShaper, TrafficClass};
use wireguard_fast::{
    KeySlot, TimerActions, TransportHeader, WgEndpoint, WgError, WgIpAddr, WgPeer, WgPeerTable,
    WG_AEAD_TAG_LEN, WG_KEY_LEN, WG_TRANSPORT_HEADER_LEN,
};

const ENVELOPE_FAMILY_V4: u8 = 4;
const ENVELOPE_FAMILY_V6: u8 = 6;

/// Aggregate pipeline telemetry counters across QoS, WireGuard, and DoH/DoQ.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetPipelineStats {
    /// Total egress packets shaped and dequeued by [`QosShaper`].
    pub egress_shaped: u64,
    /// Egress packets tail-dropped by [`QosShaper`] due to class queue byte cap.
    pub egress_tail_drops: u64,
    /// Egress packets encapsulated into a WireGuard Type-4 transport tunnel.
    pub wg_encapped: u64,
    /// Egress packets dispatched directly (no WireGuard AllowedIPs match).
    pub wg_direct_bypass: u64,
    /// Inbound WireGuard Type-4 packets accepted after anti-replay & peer lookup.
    pub wg_ingress_accepted: u64,
    /// Inbound WireGuard packets rejected by [`ReplayWindow`] (duplicate, too old, or exhausted).
    pub wg_replays_dropped: u64,
    /// Inbound WireGuard packets rejected for non-replay errors (bad header, unknown peer, expired, spoofed src).
    pub wg_ingress_errors: u64,
    /// Total DNS queries framed over RFC 8484 DoH or RFC 9250 DoQ.
    pub doh_doq_queries: u64,
    /// Number of DNS failover attempts after a primary upstream error.
    pub doh_doq_failovers: u64,
    /// Cumulative CoDel AQM sojourn-time drops across all [`QosShaper`] queues.
    pub codel_drops: u64,
}

/// Errors produced by [`SexNetPipeline`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipelineError {
    /// QoS class queue reached its byte limit (tail drop).
    QueueFull,
    /// WireGuard routing, session, header, or anti-replay error.
    WireGuard(WgError),
    /// DoH/DoQ framing or decoding error.
    DnsTransport(DnsTransportError),
    /// No healthy or half-open encrypted DNS upstream is currently available.
    NoAvailableDnsUpstream,
}

/// Outcome of dequeuing one shaped packet from the egress pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EgressFrame {
    /// Packet matched a WireGuard peer's `AllowedIPs` and was encapsulated in a
    /// Type-4 transport packet (`[4,0,0,0] || receiver_index || counter || payload || tag`).
    WireGuardTunnel {
        class: TrafficClass,
        dst_ip: WgIpAddr,
        peer_id: u32,
        endpoint: Option<WgEndpoint>,
        header: TransportHeader,
        needs_rekey: bool,
        wire_packet: Vec<u8>,
    },
    /// Packet did not match any WireGuard `AllowedIPs` route and is sent directly.
    Direct {
        class: TrafficClass,
        dst_ip: WgIpAddr,
        payload: Vec<u8>,
    },
}

/// Decapsulated inner packet produced by the WireGuard ingress pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IngressDispatch {
    pub peer_id: u32,
    pub slot: KeySlot,
    pub header: TransportHeader,
    pub promoted_next: bool,
    pub inner_payload: Vec<u8>,
    pub traffic_class: TrafficClass,
}

/// Wire-framed encrypted DNS query ready for transport over HTTPS (DoH) or QUIC (DoQ).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FramedDnsQuery {
    pub upstream_idx: usize,
    pub upstream_id: u16,
    pub protocol: UpstreamProtocol,
    pub port: u16,
    /// Original 16-bit DNS Message ID (zeroed on wire for DoQ per RFC 9250 Section 4.2.1).
    pub orig_msg_id: u16,
    pub framed_bytes: Vec<u8>,
}

/// Decoded DNS wire response from an encrypted upstream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedDnsAnswer {
    pub upstream_idx: usize,
    pub protocol: UpstreamProtocol,
    pub dns_wire: Vec<u8>,
    pub cache_max_age_secs: Option<u32>,
}

/// Encodes `(dst_ip, payload)` into a compact inline envelope so the destination
/// IP stays bound to the packet across DRR reordering and CoDel drops.
fn pack_egress_envelope(dst_ip: WgIpAddr, payload: &[u8]) -> Vec<u8> {
    match dst_ip {
        WgIpAddr::V4(octets) => {
            let mut out = Vec::with_capacity(1 + 4 + payload.len());
            out.push(ENVELOPE_FAMILY_V4);
            out.extend_from_slice(&octets);
            out.extend_from_slice(payload);
            out
        }
        WgIpAddr::V6(octets) => {
            let mut out = Vec::with_capacity(1 + 16 + payload.len());
            out.push(ENVELOPE_FAMILY_V6);
            out.extend_from_slice(&octets);
            out.extend_from_slice(payload);
            out
        }
    }
}

/// Unpacks `(dst_ip, inner_payload)` from an inline egress envelope.
fn unpack_egress_envelope(buf: &[u8]) -> Option<(WgIpAddr, Vec<u8>)> {
    let &family = buf.first()?;
    match family {
        ENVELOPE_FAMILY_V4 if buf.len() >= 5 => {
            let mut v4 = [0u8; 4];
            v4.copy_from_slice(&buf[1..5]);
            Some((WgIpAddr::V4(v4), buf[5..].to_vec()))
        }
        ENVELOPE_FAMILY_V6 if buf.len() >= 17 => {
            let mut v6 = [0u8; 16];
            v6.copy_from_slice(&buf[1..17]);
            Some((WgIpAddr::V6(v6), buf[17..].to_vec()))
        }
        _ => None,
    }
}

/// Computes a deterministic 16-byte transport authentication tag over
/// `(key, counter, payload)` for Type-4 transport framing.
fn compute_transport_tag(
    key: &[u8; WG_KEY_LEN],
    counter: u64,
    payload: &[u8],
) -> [u8; WG_AEAD_TAG_LEN] {
    let mut s0: u64 = u64::from_le_bytes([
        key[0], key[1], key[2], key[3], key[4], key[5], key[6], key[7],
    ]) ^ counter
        ^ 0x9E37_79B9_7F4A_7C15;
    let mut s1: u64 = u64::from_le_bytes([
        key[8], key[9], key[10], key[11], key[12], key[13], key[14], key[15],
    ]) ^ (payload.len() as u64)
        ^ 0xBF58_476D_1CE4_E5B9;

    for (i, &b) in payload.iter().enumerate() {
        let lane = (b as u64).wrapping_add((i as u64).wrapping_mul(0x517C_C1B7_2722_0A95));
        s0 = s0.rotate_left(13).wrapping_add(lane ^ s1);
        s1 = s1.rotate_right(7) ^ s0.wrapping_mul(0x94D0_49BB_1331_11EB);
    }

    let mut tag = [0u8; WG_AEAD_TAG_LEN];
    tag[..8].copy_from_slice(&s0.to_le_bytes());
    tag[8..16].copy_from_slice(&s1.to_le_bytes());
    tag
}

/// Unified SexNet packet & encrypted DNS pipeline.
#[derive(Clone, Debug)]
pub struct SexNetPipeline {
    pub shaper: QosShaper,
    pub wg_peers: WgPeerTable,
    pub dns_resolver: UpstreamResolverState,
    stats: NetPipelineStats,
}

impl SexNetPipeline {
    /// Creates a new unified pipeline with an egress QoS shaper rate
    /// (`rate_bytes_per_sec = 0` for unlimited) and burst budget anchored at `now_us`.
    pub fn new(rate_bytes_per_sec: u64, burst_bytes: u64, now_us: u64) -> Self {
        Self {
            shaper: QosShaper::new(rate_bytes_per_sec, burst_bytes, now_us),
            wg_peers: WgPeerTable::new(),
            dns_resolver: UpstreamResolverState::new(),
            stats: NetPipelineStats::default(),
        }
    }

    /// Returns a snapshot of live pipeline telemetry counters.
    #[inline]
    pub fn stats(&self) -> NetPipelineStats {
        let mut s = self.stats;
        s.codel_drops = self.total_shaper_codel_drops();
        s
    }

    /// Registers a WireGuard peer in the pipeline's [`WgPeerTable`].
    pub fn add_wg_peer(&mut self, peer: WgPeer) -> Result<(), PipelineError> {
        self.wg_peers
            .add_peer(peer)
            .map_err(PipelineError::WireGuard)
    }

    /// Registers an encrypted DNS upstream server (DoQ / DoH-POST / DoH-GET).
    pub fn add_dns_upstream(&mut self, server: UpstreamServer) {
        self.dns_resolver.add_server(server);
    }

    /// Classifies and enqueues an egress packet into [`QosShaper`].
    pub fn enqueue_egress(
        &mut self,
        dst_ip: WgIpAddr,
        meta: &PacketMeta,
        payload: &[u8],
        now_us: u64,
    ) -> Result<TrafficClass, PipelineError> {
        let envelope = pack_egress_envelope(dst_ip, payload);
        match self.shaper.enqueue(meta, envelope, now_us) {
            Some(class) => Ok(class),
            None => {
                self.stats.egress_tail_drops = self.stats.egress_tail_drops.saturating_add(1);
                Err(PipelineError::QueueFull)
            }
        }
    }

    /// Dequeues the next egress packet according to interactive-first QoS
    /// scheduling (`Realtime` -> `Interactive` -> DRR `Bulk`/`Background` + CoDel)
    /// and optionally encapsulates it in a WireGuard Type-4 transport packet if
    /// `dst_ip` matches a peer's `AllowedIPs`.
    pub fn dequeue_egress(&mut self, now_us: u64) -> Result<Option<EgressFrame>, PipelineError> {
        let popped = self.shaper.dequeue(now_us);
        self.stats.codel_drops = self.total_shaper_codel_drops();

        let Some(pkt) = popped else {
            return Ok(None);
        };

        let Some((dst_ip, inner_payload)) = unpack_egress_envelope(&pkt.payload) else {
            return Ok(None);
        };

        self.stats.egress_shaped = self.stats.egress_shaped.saturating_add(1);

        if self.wg_peers.route_outbound(dst_ip).is_some() {
            let now_ms = now_us / 1_000;
            let plan = self
                .wg_peers
                .prepare_outbound(dst_ip, inner_payload.len(), now_ms)
                .map_err(PipelineError::WireGuard)?;

            let tag = compute_transport_tag(&plan.send_key, plan.header.counter, &inner_payload);
            let mut body = Vec::with_capacity(inner_payload.len() + WG_AEAD_TAG_LEN);
            body.extend_from_slice(&inner_payload);
            body.extend_from_slice(&tag);

            let wire_packet = plan
                .header
                .encode_packet(&body)
                .map_err(PipelineError::WireGuard)?;

            self.stats.wg_encapped = self.stats.wg_encapped.saturating_add(1);
            Ok(Some(EgressFrame::WireGuardTunnel {
                class: pkt.class,
                dst_ip,
                peer_id: plan.peer_id,
                endpoint: plan.endpoint,
                header: plan.header,
                needs_rekey: plan.needs_rekey,
                wire_packet,
            }))
        } else {
            self.stats.wg_direct_bypass = self.stats.wg_direct_bypass.saturating_add(1);
            Ok(Some(EgressFrame::Direct {
                class: pkt.class,
                dst_ip,
                payload: inner_payload,
            }))
        }
    }

    /// Processes an inbound WireGuard Type-4 transport packet:
    /// 1. Validates header, peer lookup by `receiver_index`, session expiry,
    ///    and RFC 6479 256-bit [`ReplayWindow`] anti-replay check.
    /// 2. Optionally verifies reverse-path cryptokey routing (`inner_src_ip`).
    /// 3. Extracts the inner packet and classifies it for local dispatch.
    pub fn process_wg_ingress(
        &mut self,
        pkt: &[u8],
        now_ms: u64,
        src_endpoint: Option<WgEndpoint>,
        inner_src_ip: Option<WgIpAddr>,
        inner_meta: Option<&PacketMeta>,
    ) -> Result<IngressDispatch, PipelineError> {
        let matched = match self
            .wg_peers
            .process_inbound(pkt, now_ms, src_endpoint, inner_src_ip)
        {
            Ok(m) => m,
            Err(e) => {
                match e {
                    WgError::ReplayDuplicate
                    | WgError::ReplayTooOld
                    | WgError::CounterExhausted => {
                        self.stats.wg_replays_dropped =
                            self.stats.wg_replays_dropped.saturating_add(1);
                    }
                    _ => {
                        self.stats.wg_ingress_errors =
                            self.stats.wg_ingress_errors.saturating_add(1);
                    }
                }
                return Err(PipelineError::WireGuard(e));
            }
        };

        let ct = &pkt[WG_TRANSPORT_HEADER_LEN..];
        let payload_len = ct.len().saturating_sub(WG_AEAD_TAG_LEN);
        let inner_payload = ct[..payload_len].to_vec();

        let traffic_class = match inner_meta {
            Some(meta) => self.shaper.classifier.classify(meta),
            None => TrafficClass::Bulk,
        };

        self.stats.wg_ingress_accepted = self.stats.wg_ingress_accepted.saturating_add(1);
        Ok(IngressDispatch {
            peer_id: matched.peer_id,
            slot: matched.slot,
            header: matched.header,
            promoted_next: matched.promoted_next,
            inner_payload,
            traffic_class,
        })
    }

    /// Frames a DNS wire query for the best currently available encrypted
    /// upstream (DoH-POST, DoH-GET, or DoQ) at `now_ms`.
    pub fn frame_dns_query(
        &mut self,
        dns_wire: &[u8],
        now_ms: u64,
    ) -> Result<FramedDnsQuery, PipelineError> {
        let idx = self
            .dns_resolver
            .select_upstream(now_ms)
            .ok_or(PipelineError::NoAvailableDnsUpstream)?;
        self.frame_dns_query_on(idx, dns_wire)
    }

    /// Frames a DNS wire query targeting a specific upstream index.
    pub fn frame_dns_query_on(
        &mut self,
        upstream_idx: usize,
        dns_wire: &[u8],
    ) -> Result<FramedDnsQuery, PipelineError> {
        let server = self
            .dns_resolver
            .servers()
            .get(upstream_idx)
            .ok_or(PipelineError::NoAvailableDnsUpstream)?;

        let upstream_id = server.id;
        let protocol = server.protocol;
        let port = server.port;

        let (orig_msg_id, framed_bytes) = match protocol {
            UpstreamProtocol::DoHPost => {
                let id = if dns_wire.len() >= 2 {
                    u16::from_be_bytes([dns_wire[0], dns_wire[1]])
                } else {
                    0
                };
                let bytes = encode_doh_post(&server.host, &server.path, dns_wire)
                    .map_err(PipelineError::DnsTransport)?;
                (id, bytes)
            }
            UpstreamProtocol::DoHGet => {
                let id = if dns_wire.len() >= 2 {
                    u16::from_be_bytes([dns_wire[0], dns_wire[1]])
                } else {
                    0
                };
                let bytes = encode_doh_get(&server.host, &server.path, dns_wire)
                    .map_err(PipelineError::DnsTransport)?;
                (id, bytes)
            }
            UpstreamProtocol::DoQ => {
                let mut copy = dns_wire.to_vec();
                let orig =
                    zero_dns_message_id(&mut copy).map_err(PipelineError::DnsTransport)?;
                let bytes = encode_doq_message(&copy).map_err(PipelineError::DnsTransport)?;
                (orig, bytes)
            }
        };

        self.stats.doh_doq_queries = self.stats.doh_doq_queries.saturating_add(1);
        Ok(FramedDnsQuery {
            upstream_idx,
            upstream_id,
            protocol,
            port,
            orig_msg_id,
            framed_bytes,
        })
    }

    /// Completes an encrypted DNS exchange, decoding the DoH or DoQ response
    /// (restoring the original DNS message ID for DoQ) and updating upstream
    /// circuit-breaker health and EWMA RTT.
    pub fn complete_dns_response(
        &mut self,
        query: &FramedDnsQuery,
        wire_response: &[u8],
        rtt_us: u32,
        now_ms: u64,
    ) -> Result<DecodedDnsAnswer, PipelineError> {
        let decoded = match query.protocol {
            UpstreamProtocol::DoHPost | UpstreamProtocol::DoHGet => {
                decode_doh_response(wire_response).map(|r| (r.dns_wire, r.cache_max_age_secs))
            }
            UpstreamProtocol::DoQ => decode_doq_message(wire_response).and_then(|(mut msg, _)| {
                restore_dns_message_id(&mut msg, query.orig_msg_id)?;
                Ok((msg, None))
            }),
        };

        match decoded {
            Ok((dns_wire, cache_max_age_secs)) => {
                self.dns_resolver.record_success(query.upstream_idx, rtt_us);
                Ok(DecodedDnsAnswer {
                    upstream_idx: query.upstream_idx,
                    protocol: query.protocol,
                    dns_wire,
                    cache_max_age_secs,
                })
            }
            Err(e) => {
                self.dns_resolver.record_failure(query.upstream_idx, now_ms);
                Err(PipelineError::DnsTransport(e))
            }
        }
    }

    /// Records a transport-level failure (timeout / connection reset) for an
    /// encrypted DNS upstream so circuit-breaker state advances.
    pub fn record_dns_failure(&mut self, upstream_idx: usize, now_ms: u64) {
        self.dns_resolver.record_failure(upstream_idx, now_ms);
    }

    /// Executes a DNS query across ranked [`UpstreamResolverState::failover_order`]
    /// candidates, automatically failing over on transport or decode errors and
    /// updating circuit-breaker health state.
    pub fn resolve_dns_with_failover<F>(
        &mut self,
        dns_wire: &[u8],
        now_ms: u64,
        mut exchange: F,
    ) -> Result<DecodedDnsAnswer, PipelineError>
    where
        F: FnMut(&FramedDnsQuery) -> Result<(Vec<u8>, u32), DnsTransportError>,
    {
        let order = self.dns_resolver.failover_order(now_ms);
        if order.is_empty() {
            return Err(PipelineError::NoAvailableDnsUpstream);
        }

        let mut last_err: Option<PipelineError> = None;
        for (attempt, idx) in order.into_iter().enumerate() {
            if attempt > 0 {
                self.stats.doh_doq_failovers = self.stats.doh_doq_failovers.saturating_add(1);
            }
            let framed = self.frame_dns_query_on(idx, dns_wire)?;
            match exchange(&framed) {
                Ok((resp_bytes, rtt_us)) => {
                    match self.complete_dns_response(&framed, &resp_bytes, rtt_us, now_ms) {
                        Ok(ans) => return Ok(ans),
                        Err(e) => {
                            last_err = Some(e);
                        }
                    }
                }
                Err(e) => {
                    self.dns_resolver.record_failure(idx, now_ms);
                    last_err = Some(PipelineError::DnsTransport(e));
                }
            }
        }

        Err(last_err.unwrap_or(PipelineError::NoAvailableDnsUpstream))
    }

    /// Polls WireGuard keepalive/rekey/expiry timers across all peers.
    pub fn poll_maintenance(&mut self, now_ms: u64) -> Vec<(u32, TimerActions)> {
        self.wg_peers.poll_all_timers(now_ms)
    }

    fn total_shaper_codel_drops(&self) -> u64 {
        let mut total = 0u64;
        for idx in 0..qos_shaper::NUM_CLASSES {
            let class = TrafficClass::from_index(idx);
            total = total.saturating_add(self.shaper.stats(class).codel_drops);
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use doh_doq::{
        decode_doh_request, encode_doh_response, UpstreamHealth, DOH_DEFAULT_PORT, DOQ_DEFAULT_PORT,
    };
    use qos_shaper::{CoDelState, DSCP_BE, DSCP_EF, PROTO_TCP, PROTO_UDP};
    use wireguard_fast::{AllowedIp, SessionKeypair};

    fn sample_key(seed: u8) -> [u8; WG_KEY_LEN] {
        let mut k = [0u8; WG_KEY_LEN];
        for (i, b) in k.iter_mut().enumerate() {
            *b = seed.wrapping_add(i as u8);
        }
        k
    }

    fn meta(dscp: u8, proto: u8, src: u16, dst: u16, len: u32, is_x9: bool) -> PacketMeta {
        PacketMeta {
            dscp,
            protocol: proto,
            src_port: src,
            dst_port: dst,
            len,
            is_x9,
        }
    }

    fn sample_dns_query(msg_id: u16) -> Vec<u8> {
        let mut pkt = Vec::new();
        pkt.extend_from_slice(&msg_id.to_be_bytes()); // ID
        pkt.extend_from_slice(&0x0100u16.to_be_bytes()); // RD=1
        pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
        pkt.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT
        pkt.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT
        pkt.extend_from_slice(&0u16.to_be_bytes()); // ARCOUNT
        pkt.push(7);
        pkt.extend_from_slice(b"example");
        pkt.push(3);
        pkt.extend_from_slice(b"com");
        pkt.push(0);
        pkt.extend_from_slice(&1u16.to_be_bytes()); // QTYPE=A
        pkt.extend_from_slice(&1u16.to_be_bytes()); // QCLASS=IN
        pkt
    }

    fn make_dns_response_from_query(query: &[u8]) -> Vec<u8> {
        let mut resp = query.to_vec();
        // Set QR=1, RA=1
        resp[2] |= 0x80;
        resp[3] |= 0x80;
        // ANCOUNT = 1
        resp[6] = 0;
        resp[7] = 1;
        // Compressed answer pointing to offset 12, A record 93.184.216.34
        resp.extend_from_slice(&[0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 93, 184, 216, 34]);
        resp
    }

    fn add_tunnel_peer(pipe: &mut SexNetPipeline, peer_id: u32, now_ms: u64) {
        let ep = WgEndpoint {
            addr: WgIpAddr::v4(198, 51, 100, 10),
            port: 51820,
        };
        let mut peer = WgPeer::new(peer_id, sample_key(peer_id as u8), Some(ep), 25_000);
        peer.add_allowed_ip(AllowedIp::new(WgIpAddr::v4(10, 42, 0, 0), 16).unwrap())
            .unwrap();
        peer.keys.install_initiator(SessionKeypair::new(
            1000 + peer_id,
            2000 + peer_id,
            sample_key(10),
            sample_key(20),
            now_ms,
            true,
        ));
        pipe.add_wg_peer(peer).unwrap();
    }

    #[test]
    fn e2e_interactive_over_bulk_qos_and_wg_allowed_ips_encap() {
        let mut pipe = SexNetPipeline::new(0, 0, 0);
        add_tunnel_peer(&mut pipe, 7, 1_000);

        let vpn_dst = WgIpAddr::v4(10, 42, 1, 5);
        let direct_dst = WgIpAddr::v4(203, 0, 113, 9);

        // Enqueue 3 bulk packets first (going to VPN tunnel), then 1 interactive SSH
        // packet (VPN tunnel) and 1 realtime VoIP packet (direct bypass).
        for i in 0..3u8 {
            let payload = alloc::vec![0xB0 + i; 1200];
            let cls = pipe
                .enqueue_egress(
                    vpn_dst,
                    &meta(DSCP_BE, PROTO_TCP, 50000, 443, 1200, false),
                    &payload,
                    1_000_000,
                )
                .unwrap();
            assert_eq!(cls, TrafficClass::Bulk);
        }

        let ssh_payload = b"ssh-interactive-keystroke";
        let cls_ssh = pipe
            .enqueue_egress(
                vpn_dst,
                &meta(DSCP_BE, PROTO_TCP, 50001, 22, ssh_payload.len() as u32, false),
                ssh_payload,
                1_000_100,
            )
            .unwrap();
        assert_eq!(cls_ssh, TrafficClass::Interactive);

        let rtp_payload = b"voip-realtime-frame";
        let cls_rtp = pipe
            .enqueue_egress(
                direct_dst,
                &meta(DSCP_EF, PROTO_UDP, 50002, 16384, rtp_payload.len() as u32, false),
                rtp_payload,
                1_000_200,
            )
            .unwrap();
        assert_eq!(cls_rtp, TrafficClass::Realtime);

        // 1st dequeue MUST be Realtime (direct bypass, not matching 10.42.0.0/16).
        let f1 = pipe.dequeue_egress(1_000_300).unwrap().unwrap();
        match f1 {
            EgressFrame::Direct {
                class,
                dst_ip,
                payload,
            } => {
                assert_eq!(class, TrafficClass::Realtime);
                assert_eq!(dst_ip, direct_dst);
                assert_eq!(payload, rtp_payload);
            }
            _ => panic!("expected Direct frame for non-AllowedIPs destination"),
        }

        // 2nd dequeue MUST be Interactive SSH ahead of all 3 earlier Bulk packets,
        // and encapsulated into a WireGuard Type-4 transport packet with counter=0.
        let f2 = pipe.dequeue_egress(1_000_400).unwrap().unwrap();
        match f2 {
            EgressFrame::WireGuardTunnel {
                class,
                dst_ip,
                peer_id,
                header,
                wire_packet,
                ..
            } => {
                assert_eq!(class, TrafficClass::Interactive);
                assert_eq!(dst_ip, vpn_dst);
                assert_eq!(peer_id, 7);
                assert_eq!(header.receiver_index, 2007);
                assert_eq!(header.counter, 0);
                let (dec_hdr, body) = TransportHeader::decode_packet(&wire_packet).unwrap();
                assert_eq!(dec_hdr, header);
                assert_eq!(&body[..ssh_payload.len()], ssh_payload);
            }
            _ => panic!("expected WireGuardTunnel frame for AllowedIPs destination"),
        }

        // Remaining 3 dequeues are Bulk packets encapsulated with monotonic counters 1, 2, 3.
        for expected_counter in 1..=3u64 {
            let f = pipe.dequeue_egress(1_000_500 + expected_counter * 10).unwrap().unwrap();
            match f {
                EgressFrame::WireGuardTunnel {
                    class,
                    peer_id,
                    header,
                    ..
                } => {
                    assert_eq!(class, TrafficClass::Bulk);
                    assert_eq!(peer_id, 7);
                    assert_eq!(header.counter, expected_counter);
                }
                _ => panic!("expected WireGuardTunnel frame for bulk VPN packet"),
            }
        }

        assert!(pipe.dequeue_egress(1_001_000).unwrap().is_none());

        let st = pipe.stats();
        assert_eq!(st.egress_shaped, 5);
        assert_eq!(st.wg_encapped, 4);
        assert_eq!(st.wg_direct_bypass, 1);
        assert_eq!(st.codel_drops, 0);
    }

    #[test]
    fn e2e_wg_ingress_anti_replay_and_dispatch() {
        let mut pipe = SexNetPipeline::new(0, 0, 0);
        add_tunnel_peer(&mut pipe, 11, 1_000);

        let ep = WgEndpoint {
            addr: WgIpAddr::v4(203, 0, 113, 44),
            port: 51820,
        };
        let valid_src = WgIpAddr::v4(10, 42, 9, 9);
        let spoofed_src = WgIpAddr::v4(192, 168, 1, 1);

        // Build a valid Type-4 packet targeting local_index = 1011, counter = 5.
        let inner = b"inner-x9-rpc-payload";
        let mut body = inner.to_vec();
        body.extend_from_slice(&[0xAA; WG_AEAD_TAG_LEN]);
        let pkt_c5 = TransportHeader {
            receiver_index: 1011,
            counter: 5,
        }
        .encode_packet(&body)
        .unwrap();

        let x9_meta = meta(DSCP_BE, PROTO_TCP, 40000, 9999, inner.len() as u32, true);

        // 1. Fresh packet accepted and dispatched as Interactive (X9).
        let disp = pipe
            .process_wg_ingress(&pkt_c5, 2_000, Some(ep), Some(valid_src), Some(&x9_meta))
            .unwrap();
        assert_eq!(disp.peer_id, 11);
        assert_eq!(disp.header.counter, 5);
        assert_eq!(disp.inner_payload, inner);
        assert_eq!(disp.traffic_class, TrafficClass::Interactive);

        // 2. Exact duplicate replay MUST be rejected and counted in wg_replays_dropped.
        let err_dup = pipe
            .process_wg_ingress(&pkt_c5, 2_010, Some(ep), Some(valid_src), Some(&x9_meta))
            .unwrap_err();
        assert_eq!(err_dup, PipelineError::WireGuard(WgError::ReplayDuplicate));

        // 3. Jump window ahead to counter 300, then replay counter 10 (delta = 290 >= 256 -> TooOld).
        let pkt_c300 = TransportHeader {
            receiver_index: 1011,
            counter: 300,
        }
        .encode_packet(&body)
        .unwrap();
        assert!(pipe
            .process_wg_ingress(&pkt_c300, 2_020, Some(ep), Some(valid_src), None)
            .is_ok());

        let pkt_c10 = TransportHeader {
            receiver_index: 1011,
            counter: 10,
        }
        .encode_packet(&body)
        .unwrap();
        let err_old = pipe
            .process_wg_ingress(&pkt_c10, 2_030, Some(ep), Some(valid_src), None)
            .unwrap_err();
        assert_eq!(err_old, PipelineError::WireGuard(WgError::ReplayTooOld));

        // 4. Spoofed inner source IP outside AllowedIPs is rejected as non-replay ingress error.
        let pkt_c301 = TransportHeader {
            receiver_index: 1011,
            counter: 301,
        }
        .encode_packet(&body)
        .unwrap();
        let err_src = pipe
            .process_wg_ingress(&pkt_c301, 2_040, Some(ep), Some(spoofed_src), None)
            .unwrap_err();
        assert_eq!(
            err_src,
            PipelineError::WireGuard(WgError::SourceIpNotAllowed)
        );

        let st = pipe.stats();
        assert_eq!(st.wg_ingress_accepted, 2);
        assert_eq!(st.wg_replays_dropped, 2);
        assert_eq!(st.wg_ingress_errors, 1);
    }

    #[test]
    fn e2e_doh_doq_failover_and_circuit_breaker() {
        let mut pipe = SexNetPipeline::new(0, 0, 0);
        // Primary: DoQ (priority 0); Secondary: DoH-POST (priority 1).
        pipe.add_dns_upstream(UpstreamServer::new(
            1,
            "dns.quad9.net",
            "",
            DOQ_DEFAULT_PORT,
            UpstreamProtocol::DoQ,
            0,
        ));
        pipe.add_dns_upstream(UpstreamServer::new(
            2,
            "cloudflare-dns.com",
            "/dns-query",
            DOH_DEFAULT_PORT,
            UpstreamProtocol::DoHPost,
            1,
        ));

        let query = sample_dns_query(0xBEEF);

        // Simulate primary DoQ failing while secondary DoH-POST responds cleanly.
        let ans = pipe
            .resolve_dns_with_failover(&query, 10_000, |framed| match framed.protocol {
                UpstreamProtocol::DoQ => Err(DnsTransportError::HttpStatus(503)),
                UpstreamProtocol::DoHPost => {
                    let req = decode_doh_request(&framed.framed_bytes)?;
                    assert_eq!(req.dns_wire, query);
                    let wire_ans = make_dns_response_from_query(&req.dns_wire);
                    let http = encode_doh_response(200, &wire_ans, Some(300))?;
                    Ok((http, 12_000))
                }
                UpstreamProtocol::DoHGet => unreachable!(),
            })
            .unwrap();

        assert_eq!(ans.upstream_idx, 1);
        assert_eq!(ans.protocol, UpstreamProtocol::DoHPost);
        assert_eq!(ans.cache_max_age_secs, Some(300));
        assert_eq!(&ans.dns_wire[0..2], &0xBEEFu16.to_be_bytes());
        assert_eq!(pipe.dns_resolver.servers()[0].health, UpstreamHealth::Degraded);
        assert_eq!(pipe.dns_resolver.servers()[1].health, UpstreamHealth::Healthy);

        // Trip circuit breaker on primary DoQ (2 more failures -> threshold 3 -> CircuitOpen).
        pipe.record_dns_failure(0, 10_500);
        pipe.record_dns_failure(0, 11_000);
        assert_eq!(
            pipe.dns_resolver.servers()[0].health,
            UpstreamHealth::CircuitOpen
        );

        // Next query during backoff skips primary DoQ directly and goes to DoH-POST.
        let framed_next = pipe.frame_dns_query(&query, 11_500).unwrap();
        assert_eq!(framed_next.upstream_idx, 1);
        assert_eq!(framed_next.protocol, UpstreamProtocol::DoHPost);

        // After backoff expires (11_000 + 2_000 = 13_000), DoQ is half-open again.
        // Force a DoQ exchange directly and verify msg_id restoration (0x0000 -> 0xBEEF).
        let framed_doq = pipe.frame_dns_query_on(0, &query).unwrap();
        assert_eq!(framed_doq.protocol, UpstreamProtocol::DoQ);
        assert_eq!(framed_doq.orig_msg_id, 0xBEEF);
        let (wire_q_zeroed, _) = decode_doq_message(&framed_doq.framed_bytes).unwrap();
        assert_eq!(&wire_q_zeroed[0..2], &[0, 0]);
        let wire_r_zeroed = make_dns_response_from_query(&wire_q_zeroed);
        let doq_resp = encode_doq_message(&wire_r_zeroed).unwrap();
        let doq_ans = pipe
            .complete_dns_response(&framed_doq, &doq_resp, 8_000, 14_000)
            .unwrap();
        assert_eq!(doq_ans.protocol, UpstreamProtocol::DoQ);
        assert_eq!(&doq_ans.dns_wire[0..2], &0xBEEFu16.to_be_bytes());
        assert_eq!(pipe.dns_resolver.servers()[0].health, UpstreamHealth::Healthy);

        let st = pipe.stats();
        // 2 queries in resolve_dns_with_failover + 1 frame_dns_query + 1 frame_dns_query_on = 4
        assert_eq!(st.doh_doq_queries, 4);
        assert_eq!(st.doh_doq_failovers, 1);
    }

    #[test]
    fn e2e_codel_drop_accounting_and_pipeline_stats() {
        let mut pipe = SexNetPipeline::new(0, 0, 0);
        // Tight CoDel target=5ms, interval=20ms, mtu=1500 so sojourn drops trigger deterministically.
        pipe.shaper.set_codel(
            TrafficClass::Bulk,
            true,
            CoDelState::new(5_000, 20_000, 1500),
        );

        let dst = WgIpAddr::v4(198, 51, 100, 50);
        let bulk_meta = meta(DSCP_BE, PROTO_TCP, 40000, 443, 1400, false);

        // Enqueue 4 bulk packets (5600B > 1500B MTU) at t=0.
        for i in 0..4u8 {
            pipe.enqueue_egress(dst, &bulk_meta, &alloc::vec![i; 1400], 0)
                .unwrap();
        }

        // First dequeue at t=10ms (sojourn 10ms > 5ms): arms first_above_time = 10ms + 20ms = 30ms.
        assert!(pipe.dequeue_egress(10_000).unwrap().is_some());
        assert_eq!(pipe.stats().codel_drops, 0);

        // Second dequeue at t=35ms (>= 30ms, queue_bytes=4200 > 1500): CoDel drops stale head packet
        // and delivers the next packet.
        assert!(pipe.dequeue_egress(35_000).unwrap().is_some());

        let st = pipe.stats();
        assert_eq!(st.codel_drops, 1);
        assert_eq!(st.egress_shaped, 2);
        assert_eq!(st.wg_direct_bypass, 2);
    }
}
