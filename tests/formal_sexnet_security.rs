// SPDX-License-Identifier: GPL-3.0-only
//! Formal Security & Equivalence Proofs for SexNet:
//! 1. RFC 6479 256-Bit `ReplayWindow` Formal Equivalence Proof (10,000-step PRNG
//!    trace verified against an exact `HashSet<u64>` + `max_seen` shadow oracle).
//! 2. WireGuard `AllowedIPs` LPM Routing Equivalence Proof (500+ IPv4 and 500+ IPv6
//!    randomized probes verified against an independent bit-by-bit brute-force
//!    longest-prefix oracle + 100% reverse-path spoofing rejection).
//! 3. Interactive-First `QosShaper` Starvation-Freedom & CoDel Bufferbloat Proof
//!    (saturation under 100% Bulk/Background with Realtime/Interactive bursts,
//!    bounded interactive latency, DRR progress, anti-starvation guard, CoDel AQM).
//! 4. RFC 8484 DoH / RFC 9250 DoQ Wire-Safety & Circuit-Breaker Failover Proof
//!    (100 random DNS query lengths round-trip across DoH GET/POST/Response and
//!    fragmented DoQ streams, mandatory `msg_id == 0` enforcement, injection/
//!    malformed-input rejection, and circuit-breaker failover + half-open recovery).
//!
//! Host-runnable standalone verification:
//! ```sh
//! rustc --edition=2021 --test -D warnings tests/formal_sexnet_security.rs -o /tmp/t_formal_net && /tmp/t_formal_net
//! ```

#[path = "../servers/sexnet/src/net_pipeline.rs"]
#[allow(dead_code)]
mod net_pipeline;

use std::collections::HashSet;

use net_pipeline::doh_doq::{
    base64url_decode, base64url_encode, decode_doh_request, decode_doh_response,
    decode_doq_message, encode_doh_get, encode_doh_post, encode_doh_response, encode_doq_message,
    restore_dns_message_id, zero_dns_message_id, DnsTransportError, DohMethod, DoqStreamParser,
    UpstreamHealth, UpstreamProtocol, UpstreamResolverState, UpstreamServer, DOH_DEFAULT_PORT,
    DOQ_DEFAULT_PORT, MIN_DNS_MESSAGE_LEN,
};
use net_pipeline::qos_shaper::{
    CoDelState, PacketMeta, QosShaper, TrafficClass, DEFAULT_CODEL_INTERVAL_US,
    DEFAULT_CODEL_TARGET_US, DSCP_BE, DSCP_CS1, DSCP_EF, PROTO_ICMP, PROTO_TCP, PROTO_UDP,
};
use net_pipeline::wireguard_fast::{
    AllowedIp, ReplayDecision, ReplayWindow, SessionKeypair, TransportHeader, WgError, WgIpAddr,
    WgPeer, WgPeerTable, REJECT_AFTER_MESSAGES, WG_AEAD_TAG_LEN, WG_KEY_LEN,
    WG_REPLAY_WINDOW_BITS,
};
use net_pipeline::{PipelineError, SexNetPipeline};

/// Deterministic SplitMix64 PRNG so every formal proof trace is 100% reproducible.
struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_range(&mut self, upper: u64) -> u64 {
        debug_assert!(upper > 0);
        self.next_u64() % upper
    }

    fn next_u8(&mut self) -> u8 {
        (self.next_u64() & 0xFF) as u8
    }

    fn next_u16(&mut self) -> u16 {
        (self.next_u64() & 0xFFFF) as u16
    }

    fn next_u32(&mut self) -> u32 {
        (self.next_u64() & 0xFFFF_FFFF) as u32
    }
}

// ============================================================================
// 1. RFC 6479 256-Bit ReplayWindow Formal Equivalence Proof
// ============================================================================

/// Exact mathematical specification oracle for RFC 6479 256-bit anti-replay.
struct ReplayShadowOracle {
    seen: HashSet<u64>,
    max_seen: Option<u64>,
}

impl ReplayShadowOracle {
    fn new() -> Self {
        Self {
            seen: HashSet::new(),
            max_seen: None,
        }
    }

    fn check(&self, counter: u64) -> ReplayDecision {
        if counter >= REJECT_AFTER_MESSAGES {
            return ReplayDecision::CounterExhausted;
        }
        let Some(top) = self.max_seen else {
            return ReplayDecision::Accept;
        };
        if counter > top {
            return ReplayDecision::Accept;
        }
        if top - counter >= WG_REPLAY_WINDOW_BITS {
            return ReplayDecision::TooOld;
        }
        if self.seen.contains(&counter) {
            ReplayDecision::Duplicate
        } else {
            ReplayDecision::Accept
        }
    }

    fn check_and_update(&mut self, counter: u64) -> ReplayDecision {
        let decision = self.check(counter);
        if decision == ReplayDecision::Accept {
            self.seen.insert(counter);
            match self.max_seen {
                None => self.max_seen = Some(counter),
                Some(top) if counter > top => self.max_seen = Some(counter),
                _ => {}
            }
        }
        decision
    }
}

#[test]
fn proof_rfc6479_replay_window_10000_step_oracle_equivalence() {
    let mut rng = SplitMix64::new(0x5E47_6479_256B_0001);
    let mut rw = ReplayWindow::new();
    let mut oracle = ReplayShadowOracle::new();

    // Independent history of all accepted counters to assert global zero-duplicate invariant.
    let mut accepted_ever: HashSet<u64> = HashSet::new();
    let mut accepted_recent: Vec<u64> = Vec::new();

    let mut count_accept = 0usize;
    let mut count_dup = 0usize;
    let mut count_too_old = 0usize;
    let mut count_exhausted = 0usize;

    for step in 0..10_000usize {
        let top = oracle.max_seen.unwrap_or(0);
        let mode = rng.next_range(100);

        let candidate: u64 = if step == 0 {
            // Start at 0 on step 0
            0
        } else if mode < 22 {
            // In-order +1..+4
            top.saturating_add(1 + rng.next_range(4))
        } else if mode < 48 {
            // Out-of-order within 256-bit window (including word boundaries 63/64/127/128/191/192/255)
            let delta = if rng.next_range(4) == 0 {
                const BOUNDARIES: [u64; 9] = [0, 1, 63, 64, 127, 128, 191, 192, 255];
                BOUNDARIES[rng.next_range(BOUNDARIES.len() as u64) as usize]
            } else {
                rng.next_range(WG_REPLAY_WINDOW_BITS)
            };
            top.saturating_sub(delta)
        } else if mode < 70 {
            // Explicit duplicate of a previously accepted counter still inside the active 256-bit window
            let in_window: Vec<u64> = accepted_recent
                .iter()
                .copied()
                .filter(|&c| top.saturating_sub(c) < WG_REPLAY_WINDOW_BITS)
                .collect();
            if !in_window.is_empty() {
                let idx = rng.next_range(in_window.len() as u64) as usize;
                in_window[idx]
            } else {
                top
            }
        } else if mode < 85 {
            // Ancient counter (< top - 255)
            if top >= WG_REPLAY_WINDOW_BITS {
                let extra = if rng.next_range(3) == 0 {
                    // Exact boundary top - 256 or top - 257
                    rng.next_range(2)
                } else {
                    rng.next_range(top - WG_REPLAY_WINDOW_BITS + 1)
                };
                top - WG_REPLAY_WINDOW_BITS - extra
            } else {
                0
            }
        } else if mode < 97 {
            // Medium/large forward jumps (including exact 64/128/192/255/256/257 and >= 256 jumps)
            let jump = match rng.next_range(6) {
                0 => 64,
                1 => 128,
                2 => 255,
                3 => 256,
                4 => 257,
                _ => 258 + rng.next_range(2048),
            };
            top.saturating_add(jump)
        } else {
            // Counter exhaustion boundary probe (>= REJECT_AFTER_MESSAGES)
            if rng.next_range(2) == 0 {
                REJECT_AFTER_MESSAGES
            } else {
                u64::MAX
            }
        };

        let prev_top = oracle.max_seen;
        let rw_snapshot = rw;

        // 1. Non-mutating check must agree with oracle and leave state untouched.
        let check_actual = rw.check(candidate);
        let check_expected = oracle.check(candidate);
        assert_eq!(
            check_actual, check_expected,
            "step={step} candidate={candidate} top={prev_top:?}: check() diverged from oracle"
        );
        assert_eq!(rw, rw_snapshot, "step={step}: check() mutated ReplayWindow");

        // 2. Mutating check_and_update must agree 100% with oracle.
        let actual = rw.check_and_update(candidate);
        let expected = oracle.check_and_update(candidate);
        assert_eq!(
            actual, expected,
            "step={step} candidate={candidate} top={prev_top:?}: check_and_update() diverged"
        );
        assert_eq!(
            rw.highest(),
            oracle.max_seen,
            "step={step}: highest() diverged from oracle max_seen"
        );

        // 3. Hard security invariants: ZERO duplicate or expired counter is EVER accepted.
        match actual {
            ReplayDecision::Accept => {
                assert!(
                    candidate < REJECT_AFTER_MESSAGES,
                    "step={step}: accepted exhausted counter {candidate}"
                );
                assert!(
                    accepted_ever.insert(candidate),
                    "step={step}: SECURITY VIOLATION — duplicate counter {candidate} was accepted!"
                );
                if let Some(t) = prev_top {
                    assert!(
                        candidate > t || (t - candidate) < WG_REPLAY_WINDOW_BITS,
                        "step={step}: SECURITY VIOLATION — expired counter {candidate} accepted with top={t}!"
                    );
                }
                accepted_recent.push(candidate);
                if accepted_recent.len() > 512 {
                    accepted_recent.remove(0);
                }
                count_accept += 1;
            }
            ReplayDecision::Duplicate => {
                assert!(
                    accepted_ever.contains(&candidate),
                    "step={step}: false-positive Duplicate for unseen counter {candidate}"
                );
                count_dup += 1;
            }
            ReplayDecision::TooOld => {
                let t = prev_top.expect("TooOld impossible before initialization");
                assert!(
                    candidate <= t && (t - candidate) >= WG_REPLAY_WINDOW_BITS,
                    "step={step}: false-positive TooOld for candidate={candidate}, top={t}"
                );
                count_too_old += 1;
            }
            ReplayDecision::CounterExhausted => {
                assert!(candidate >= REJECT_AFTER_MESSAGES);
                count_exhausted += 1;
            }
        }
    }

    // Confirm all four decision branches were substantially exercised.
    assert!(count_accept > 1_000, "too few Accept cases: {count_accept}");
    assert!(count_dup > 1_000, "too few Duplicate cases: {count_dup}");
    assert!(count_too_old > 500, "too few TooOld cases: {count_too_old}");
    assert!(
        count_exhausted > 50,
        "too few CounterExhausted cases: {count_exhausted}"
    );
}

#[test]
fn proof_rfc6479_replay_window_exhaustive_shift_and_exhaustion_boundaries() {
    // Exhaustively test every single shift amount 1..=260 from a populated window
    // containing alternating bits across all 4 u64 words.
    for shift in 1u64..=260 {
        let mut rw = ReplayWindow::new();
        let mut oracle = ReplayShadowOracle::new();

        // Populate base window at top = 500 with a dense bit pattern across all 256 bits.
        let base_top = 500u64;
        assert_eq!(rw.check_and_update(base_top), oracle.check_and_update(base_top));
        for delta in 1u64..WG_REPLAY_WINDOW_BITS {
            if (delta % 3 == 0) || (delta % 64 == 0) || (delta % 64 == 63) || delta == 255 {
                let c = base_top - delta;
                assert_eq!(rw.check_and_update(c), oracle.check_and_update(c));
            }
        }

        // Advance by exact `shift`.
        let new_top = base_top + shift;
        assert_eq!(
            rw.check_and_update(new_top),
            oracle.check_and_update(new_top),
            "shift={shift}: advance mismatch"
        );

        // Probe EVERY counter in [new_top - 260, new_top] against the shadow oracle.
        for c in (new_top - 260)..=new_top {
            assert_eq!(
                rw.check(c),
                oracle.check(c),
                "shift={shift} probe={c}: bitmap shift bit-level mismatch"
            );
        }
    }

    // Exhaustion boundary around REJECT_AFTER_MESSAGES.
    let mut rw = ReplayWindow::new();
    let last_valid = REJECT_AFTER_MESSAGES - 1;
    assert_eq!(rw.check_and_update(last_valid - 1), ReplayDecision::Accept);
    assert_eq!(rw.check_and_update(last_valid), ReplayDecision::Accept);
    assert_eq!(rw.check_and_update(last_valid), ReplayDecision::Duplicate);
    assert_eq!(
        rw.check_and_update(REJECT_AFTER_MESSAGES),
        ReplayDecision::CounterExhausted
    );
    assert_eq!(rw.check_and_update(u64::MAX), ReplayDecision::CounterExhausted);
    assert_eq!(rw.highest(), Some(last_valid));
}

// ============================================================================
// 2. WireGuard AllowedIPs LPM Routing Equivalence & Spoofing Proof
// ============================================================================

/// Independent bit-by-bit prefix match oracle (does not call `AllowedIp::matches`).
fn bit_prefix_matches(net: WgIpAddr, prefix_len: u8, probe: WgIpAddr) -> bool {
    match (net, probe) {
        (WgIpAddr::V4(n), WgIpAddr::V4(p)) => {
            for bit in 0..(prefix_len as usize) {
                let byte = bit / 8;
                let shift = 7 - (bit % 8);
                if ((n[byte] >> shift) & 1) != ((p[byte] >> shift) & 1) {
                    return false;
                }
            }
            true
        }
        (WgIpAddr::V6(n), WgIpAddr::V6(p)) => {
            for bit in 0..(prefix_len as usize) {
                let byte = bit / 8;
                let shift = 7 - (bit % 8);
                if ((n[byte] >> shift) & 1) != ((p[byte] >> shift) & 1) {
                    return false;
                }
            }
            true
        }
        _ => false,
    }
}

/// Independent brute-force longest-prefix-match reference scan.
fn brute_force_lpm(routes: &[(u32, WgIpAddr, u8)], probe: WgIpAddr) -> Option<u32> {
    let mut best: Option<(u8, u32)> = None;
    for &(peer_id, net, plen) in routes {
        if bit_prefix_matches(net, plen, probe) {
            best = match best {
                Some((best_len, best_peer)) if best_len >= plen => Some((best_len, best_peer)),
                _ => Some((plen, peer_id)),
            };
        }
    }
    best.map(|(_, peer_id)| peer_id)
}

fn sample_key(seed: u8) -> [u8; WG_KEY_LEN] {
    let mut k = [0u8; WG_KEY_LEN];
    for (i, b) in k.iter_mut().enumerate() {
        *b = seed.wrapping_add(i as u8).wrapping_mul(31);
    }
    k
}

#[test]
fn proof_allowed_ips_lpm_500_v4_and_v6_probes_and_spoofing_rejection() {
    let mut table = WgPeerTable::new();
    let mut routes: Vec<(u32, WgIpAddr, u8)> = Vec::new();

    // Construct overlapping IPv4 (/0, /8, /16, /24, /32) and IPv6 (/0, /8, /32, /64, /128)
    // prefixes across 8 distinct peers with unique (network, prefix_len) entries.
    let v6 = |a: u8, b: u8, c: u8, d: u8, e: u8, f: u8, g: u8, h: u8| -> WgIpAddr {
        WgIpAddr::V6([a, b, c, d, e, f, g, h, 0, 0, 0, 0, 0, 0, 0, 0])
    };
    let v6_host = [
        0xfd, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x42,
    ];

    let peer_specs: &[(u32, &[(WgIpAddr, u8)])] = &[
        // Peer 1: default catch-all /0 (both IPv4 and IPv6)
        (1, &[(WgIpAddr::v4(0, 0, 0, 0), 0), (WgIpAddr::v6([0; 16]), 0)]),
        // Peer 2: 10.0.0.0/8 and fd00::/8
        (2, &[(WgIpAddr::v4(10, 0, 0, 0), 8), (v6(0xfd, 0, 0, 0, 0, 0, 0, 0), 8)]),
        // Peer 3: 10.42.0.0/16 and fd10:2030::/32
        (
            3,
            &[
                (WgIpAddr::v4(10, 42, 0, 0), 16),
                (v6(0xfd, 0x10, 0x20, 0x30, 0, 0, 0, 0), 32),
            ],
        ),
        // Peer 4: 10.42.7.0/24 and fd10:2030:4050:6070::/64
        (
            4,
            &[
                (WgIpAddr::v4(10, 42, 7, 0), 24),
                (v6(0xfd, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70), 64),
            ],
        ),
        // Peer 5: 10.42.7.99/32 and fd10:2030:4050:6070::42/128 (host routes)
        (
            5,
            &[
                (WgIpAddr::v4(10, 42, 7, 99), 32),
                (WgIpAddr::v6(v6_host), 128),
            ],
        ),
        // Peer 6: 172.16.0.0/16 and 2001:db8::/32
        (
            6,
            &[
                (WgIpAddr::v4(172, 16, 0, 0), 16),
                (v6(0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0), 32),
            ],
        ),
        // Peer 7: 172.16.88.0/24 and 2001:db8:cafe:babe::/64
        (
            7,
            &[
                (WgIpAddr::v4(172, 16, 88, 0), 24),
                (v6(0x20, 0x01, 0x0d, 0xb8, 0xca, 0xfe, 0xba, 0xbe), 64),
            ],
        ),
        // Peer 8: 192.168.1.5/32
        (8, &[(WgIpAddr::v4(192, 168, 1, 5), 32)]),
    ];

    let all_peer_ids: Vec<u32> = peer_specs.iter().map(|(id, _)| *id).collect();

    for &(peer_id, prefixes) in peer_specs {
        let mut peer = WgPeer::new(peer_id, sample_key(peer_id as u8), None, 0);
        for &(net, plen) in prefixes {
            let allowed = AllowedIp::new(net, plen).expect("valid prefix");
            peer.add_allowed_ip(allowed).expect("within limit");
            routes.push((peer_id, allowed.network, allowed.prefix_len));
        }
        table.add_peer(peer).expect("add peer");
    }

    let mut rng = SplitMix64::new(0xA110_CED1_1946_0002);
    let mut v4_hits_by_peer = [0usize; 9];
    let mut v6_hits_by_peer = [0usize; 9];

    // 500 randomized IPv4 probes spanning /0, /8, /16, /24, /32 buckets.
    for i in 0..500usize {
        let probe = match i % 10 {
            0 => WgIpAddr::v4(rng.next_u8(), rng.next_u8(), rng.next_u8(), rng.next_u8()),
            1 => WgIpAddr::v4(10, rng.next_u8(), rng.next_u8(), rng.next_u8()),
            2 => WgIpAddr::v4(10, 42, rng.next_u8(), rng.next_u8()),
            3 => WgIpAddr::v4(10, 42, 7, rng.next_u8()),
            4 => WgIpAddr::v4(10, 42, 7, 99),
            5 => WgIpAddr::v4(172, 16, rng.next_u8(), rng.next_u8()),
            6 => WgIpAddr::v4(172, 16, 88, rng.next_u8()),
            7 => WgIpAddr::v4(192, 168, 1, if rng.next_range(2) == 0 { 5 } else { rng.next_u8() }),
            8 => WgIpAddr::v4(10, 42, 7, 98),
            _ => WgIpAddr::v4(203, 0, 113, rng.next_u8()),
        };

        let actual = table.route_outbound(probe);
        let expected = brute_force_lpm(&routes, probe);
        assert_eq!(
            actual, expected,
            "IPv4 probe #{i} ({probe:?}): WgPeerTable::route_outbound diverged from brute-force LPM"
        );

        let winner = actual.expect("default /0 route must match every IPv4 probe");
        v4_hits_by_peer[winner as usize] += 1;

        // Reverse-path spoofing rejection: ONLY the winning peer is allowed to source `probe`.
        for &pid in &all_peer_ids {
            assert_eq!(
                table.verify_inbound_src(pid, probe),
                pid == winner,
                "IPv4 probe #{i} ({probe:?}): reverse-path verification failed for peer {pid} (winner {winner})"
            );
        }
    }

    // 500 randomized IPv6 probes spanning /0, /8, /32, /64, /128 buckets.
    for i in 0..500usize {
        let mut bytes = [0u8; 16];
        for b in &mut bytes {
            *b = rng.next_u8();
        }
        match i % 8 {
            0 => {} // fully random (/0)
            1 => {
                bytes[0] = 0xfd; // /8
            }
            2 => {
                bytes[0] = 0xfd;
                bytes[1] = 0x10;
                bytes[2] = 0x20;
                bytes[3] = 0x30; // /32
            }
            3 => {
                bytes[..8].copy_from_slice(&[0xfd, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70]);
            }
            4 => {
                bytes = v6_host; // exact /128
            }
            5 => {
                bytes[..4].copy_from_slice(&[0x20, 0x01, 0x0d, 0xb8]); // /32
            }
            6 => {
                bytes[..8].copy_from_slice(&[0x20, 0x01, 0x0d, 0xb8, 0xca, 0xfe, 0xba, 0xbe]);
            }
            _ => {
                // One bit away from exact /128 host route -> must fall back to /64 (peer 4)
                bytes = v6_host;
                bytes[15] ^= 1;
            }
        }
        let probe = WgIpAddr::V6(bytes);

        let actual = table.route_outbound(probe);
        let expected = brute_force_lpm(&routes, probe);
        assert_eq!(
            actual, expected,
            "IPv6 probe #{i} ({probe:?}): WgPeerTable::route_outbound diverged from brute-force LPM"
        );

        let winner = actual.expect("default ::/0 route must match every IPv6 probe");
        v6_hits_by_peer[winner as usize] += 1;

        // Reverse-path spoofing rejection for every peer.
        for &pid in &all_peer_ids {
            assert_eq!(
                table.verify_inbound_src(pid, probe),
                pid == winner,
                "IPv6 probe #{i} ({probe:?}): reverse-path verification failed for peer {pid} (winner {winner})"
            );
        }
    }

    // Confirm every configured IPv4 and IPv6 prefix tier was actually hit.
    for pid in [1usize, 2, 3, 4, 5, 6, 7, 8] {
        assert!(v4_hits_by_peer[pid] > 0, "IPv4 peer {pid} never hit");
    }
    for pid in [1usize, 2, 3, 4, 5, 6, 7] {
        assert!(v6_hits_by_peer[pid] > 0, "IPv6 peer {pid} never hit");
    }
}

#[test]
fn proof_inbound_spoofing_rejection_preserves_replay_window() {
    let mut pipe = SexNetPipeline::new(0, 0, 0);

    // Peer 1 owns 10.0.0.0/8; Peer 2 owns 10.20.30.0/24.
    let mut p1 = WgPeer::new(1, sample_key(1), None, 0);
    p1.add_allowed_ip(AllowedIp::new(WgIpAddr::v4(10, 0, 0, 0), 8).unwrap())
        .unwrap();
    p1.keys.install_initiator(SessionKeypair::new(
        1001,
        2001,
        sample_key(11),
        sample_key(12),
        1_000,
        true,
    ));
    pipe.add_wg_peer(p1).unwrap();

    let mut p2 = WgPeer::new(2, sample_key(2), None, 0);
    p2.add_allowed_ip(AllowedIp::new(WgIpAddr::v4(10, 20, 30, 0), 24).unwrap())
        .unwrap();
    p2.keys.install_initiator(SessionKeypair::new(
        1002,
        2002,
        sample_key(21),
        sample_key(22),
        1_000,
        true,
    ));
    pipe.add_wg_peer(p2).unwrap();

    let body = vec![0xCC; 24 + WG_AEAD_TAG_LEN];
    let pkt = TransportHeader {
        receiver_index: 1001,
        counter: 7,
    }
    .encode_packet(&body)
    .unwrap();

    // Peer 1 attempts to spoof an IP belonging to Peer 2's more specific /24 prefix.
    let err = pipe
        .process_wg_ingress(
            &pkt,
            2_000,
            None,
            Some(WgIpAddr::v4(10, 20, 30, 40)),
            None,
        )
        .unwrap_err();
    assert_eq!(err, PipelineError::WireGuard(WgError::SourceIpNotAllowed));

    // Spoofing rejection must NOT have consumed counter 7 in Peer 1's replay window.
    let ok = pipe
        .process_wg_ingress(
            &pkt,
            2_001,
            None,
            Some(WgIpAddr::v4(10, 1, 2, 3)),
            None,
        )
        .expect("legitimate packet with same counter must still be accepted");
    assert_eq!(ok.peer_id, 1);
    assert_eq!(ok.header.counter, 7);
}

// ============================================================================
// 3. Interactive-First QoS Starvation-Freedom & CoDel Bufferbloat Proof
// ============================================================================

fn pkt_meta(dscp: u8, protocol: u8, src_port: u16, dst_port: u16, len: u32, is_x9: bool) -> PacketMeta {
    PacketMeta {
        dscp,
        protocol,
        src_port,
        dst_port,
        len,
        is_x9,
    }
}

#[test]
fn proof_qos_interactive_first_latency_bound_and_starvation_freedom() {
    // 10 MB/s egress link (10 bytes/us), 16 KiB burst.
    let mut shaper = QosShaper::new(10_000_000, 16_384, 0);
    let mut now_us: u64 = 0;

    let bulk_meta = pkt_meta(DSCP_BE, PROTO_TCP, 50000, 443, 1400, false);
    let bg_meta = pkt_meta(DSCP_CS1, PROTO_TCP, 50001, 873, 1400, false);
    let rt_meta = pkt_meta(DSCP_EF, PROTO_UDP, 50002, 16384, 160, false);
    let interactive_meta = pkt_meta(DSCP_BE, PROTO_TCP, 50003, 22, 96, false);
    let x9_meta = pkt_meta(DSCP_BE, PROTO_TCP, 50004, 9999, 128, true);

    // Pre-saturate Bulk and Background queues with 40 packets each (56 KiB each).
    for i in 0..40u8 {
        assert_eq!(
            shaper.enqueue(&bulk_meta, vec![0xB0 | (i & 0x0F); 1400], now_us),
            Some(TrafficClass::Bulk)
        );
        assert_eq!(
            shaper.enqueue(&bg_meta, vec![0xC0 | (i & 0x0F); 1400], now_us),
            Some(TrafficClass::Background)
        );
    }

    let mut max_rt_sojourn_us = 0u64;
    let mut max_int_sojourn_us = 0u64;
    let mut rt_served = 0usize;
    let mut int_served = 0usize;
    let mut bulk_served_quiet = 0usize;
    let mut bg_served_quiet = 0usize;

    // Run 20 burst/quiet cycles while keeping Bulk and Background continuously saturated.
    for cycle in 0..20usize {
        // Keep Bulk and Background saturated before each burst.
        while shaper.class_queued_packets(TrafficClass::Bulk) < 30 {
            let _ = shaper.enqueue(&bulk_meta, vec![0xB1; 1400], now_us);
        }
        while shaper.class_queued_packets(TrafficClass::Background) < 30 {
            let _ = shaper.enqueue(&bg_meta, vec![0xC1; 1400], now_us);
        }

        // Inject a burst of 3 Realtime + 4 Interactive (SSH + X9) packets (< hi_prio_burst_limit=32).
        for _ in 0..3 {
            assert_eq!(
                shaper.enqueue(&rt_meta, vec![0xE1; 160], now_us),
                Some(TrafficClass::Realtime)
            );
        }
        for j in 0..4 {
            let m = if j % 2 == 0 { &interactive_meta } else { &x9_meta };
            assert_eq!(
                shaper.enqueue(m, vec![0xA1; m.len as usize], now_us),
                Some(TrafficClass::Interactive)
            );
        }

        // Dequeue while high-priority burst is present:
        // First 3 dequeues MUST be Realtime; next 4 MUST be Interactive — NEVER Bulk/Background!
        for step in 0..7usize {
            let pkt = loop {
                if let Some(p) = shaper.dequeue(now_us) {
                    break p;
                }
                now_us += 25; // advance 25 us for token refill
            };
            let sojourn = now_us - pkt.enqueue_time_us;
            if step < 3 {
                assert_eq!(
                    pkt.class,
                    TrafficClass::Realtime,
                    "cycle={cycle} step={step}: Realtime preempted by {:?}",
                    pkt.class
                );
                max_rt_sojourn_us = max_rt_sojourn_us.max(sojourn);
                rt_served += 1;
            } else {
                assert_eq!(
                    pkt.class,
                    TrafficClass::Interactive,
                    "cycle={cycle} step={step}: Interactive preempted by {:?}",
                    pkt.class
                );
                max_int_sojourn_us = max_int_sojourn_us.max(sojourn);
                int_served += 1;
            }
            now_us += 20;
        }

        // Quiet period for Realtime/Interactive: Bulk and Background MUST make steady progress.
        for _ in 0..6 {
            now_us += 200; // 200 us = 2000 bytes of tokens at 10 MB/s
            if let Some(pkt) = shaper.dequeue(now_us) {
                match pkt.class {
                    TrafficClass::Bulk => bulk_served_quiet += 1,
                    TrafficClass::Background => bg_served_quiet += 1,
                    other => panic!("unexpected class {other:?} during quiet period"),
                }
            }
        }
    }

    assert_eq!(rt_served, 60);
    assert_eq!(int_served, 80);
    // Strict latency bound: every Realtime and Interactive packet dequeued in < 1 ms despite 100% Bulk saturation.
    assert!(
        max_rt_sojourn_us < 1_000,
        "Realtime sojourn exceeded 1ms bound: {max_rt_sojourn_us} us"
    );
    assert!(
        max_int_sojourn_us < 1_000,
        "Interactive sojourn exceeded 1ms bound: {max_int_sojourn_us} us"
    );
    // Both Bulk and Background must make progress during quiet windows (starvation-freedom).
    assert!(
        bulk_served_quiet >= 40,
        "Bulk made insufficient progress: {bulk_served_quiet}"
    );
    assert!(
        bg_served_quiet >= 20,
        "Background starved during quiet windows: {bg_served_quiet}"
    );
    // Bulk quantum (1500) is 2x Background quantum (750), so Bulk gets strictly more service.
    assert!(
        bulk_served_quiet > bg_served_quiet,
        "expected Bulk ({bulk_served_quiet}) > Background ({bg_served_quiet}) under 2:1 DRR weights"
    );
}

#[test]
fn proof_qos_anti_starvation_guard_and_codel_bufferbloat_control() {
    // Part A: Anti-starvation guard under continuous 100% Realtime flood.
    let mut shaper = QosShaper::new(0, 0, 0); // unthrottled to isolate scheduler fairness
    let rt_meta = pkt_meta(DSCP_BE, PROTO_ICMP, 0, 0, 64, false);
    let bulk_meta = pkt_meta(DSCP_BE, PROTO_TCP, 50000, 443, 1400, false);

    // Enqueue 100 Realtime packets and 5 Bulk packets.
    for _ in 0..100 {
        assert_eq!(
            shaper.enqueue(&rt_meta, vec![0x11; 64], 0),
            Some(TrafficClass::Realtime)
        );
    }
    for _ in 0..5 {
        assert_eq!(
            shaper.enqueue(&bulk_meta, vec![0x22; 1400], 0),
            Some(TrafficClass::Bulk)
        );
    }

    let limit = shaper.hi_prio_burst_limit as usize;
    assert_eq!(limit, 32);

    let mut bulk_positions = Vec::new();
    for pos in 0..105usize {
        let pkt = shaper.dequeue(pos as u64 * 10).expect("packet present");
        if pkt.class == TrafficClass::Bulk {
            bulk_positions.push(pos);
        }
    }
    // Under continuous Realtime flood, anti-starvation guard yields at indices 32, 65, 98,
    // and remaining Bulk packets drain immediately once Realtime empties.
    assert!(
        bulk_positions.len() == 5 && bulk_positions[0] == limit,
        "anti-starvation guard failed: bulk_positions={bulk_positions:?}"
    );
    assert_eq!(bulk_positions[1], 2 * limit + 1);
    assert_eq!(bulk_positions[2], 3 * limit + 2);

    // Part B: CoDel AQM drops bloated Bulk queue without ever dropping Realtime/Interactive.
    let mut codel_shaper = QosShaper::new(0, 0, 0);
    codel_shaper.set_codel(TrafficClass::Bulk, true, CoDelState::default_rfc8289());

    // Enqueue 30 Bulk packets at t=0 (42 KiB >> MTU=1500B).
    for _ in 0..30 {
        assert_eq!(
            codel_shaper.enqueue(&bulk_meta, vec![0x55; 1400], 0),
            Some(TrafficClass::Bulk)
        );
    }

    // Advance time well past DEFAULT_CODEL_TARGET_US (5ms) + DEFAULT_CODEL_INTERVAL_US (100ms).
    let t_start = DEFAULT_CODEL_TARGET_US + 15_000; // 20ms sojourn
    let _ = codel_shaper.dequeue(t_start); // arms first_above_time = t_start + 100ms
    let t_drop = t_start + DEFAULT_CODEL_INTERVAL_US + 1_000;
    let mut survived = 0usize;
    let mut t = t_drop;
    while codel_shaper.dequeue(t).is_some() {
        survived += 1;
        t += 50_000; // 50ms spacing keeps sojourn far above target
    }
    let bulk_stats = codel_shaper.stats(TrafficClass::Bulk);
    assert!(
        bulk_stats.codel_drops > 0,
        "CoDel failed to drop persistently bloated Bulk packets"
    );
    assert!(
        survived > 0 && survived < 29,
        "CoDel should drop a subset while keeping queue flowing: survived={survived}"
    );
}

// ============================================================================
// 4. DoH/DoQ Wire-Safety & Circuit-Breaker Failover Proof
// ============================================================================

fn build_random_dns_query(rng: &mut SplitMix64, len: usize, msg_id: u16) -> Vec<u8> {
    assert!(len >= MIN_DNS_MESSAGE_LEN);
    let mut pkt = vec![0u8; len];
    let id_bytes = msg_id.to_be_bytes();
    pkt[0] = id_bytes[0];
    pkt[1] = id_bytes[1];
    pkt[2] = 0x01; // RD=1
    pkt[3] = 0x00;
    pkt[4] = 0x00;
    pkt[5] = 0x01; // QDCOUNT=1
    for b in pkt.iter_mut().skip(6) {
        *b = rng.next_u8();
    }
    pkt
}

#[test]
fn proof_doh_doq_100_random_lengths_roundtrip_and_wire_safety() {
    let mut rng = SplitMix64::new(0xD04D_0092_5084_0004);

    // 100 distinct/randomized DNS query lengths covering [12..=4096], all mod-3 base64url residues.
    for i in 0..100usize {
        let len = match i {
            0 => MIN_DNS_MESSAGE_LEN,     // 12 (mod 3 == 0)
            1 => MIN_DNS_MESSAGE_LEN + 1, // 13 (mod 3 == 1)
            2 => MIN_DNS_MESSAGE_LEN + 2, // 14 (mod 3 == 2)
            3 => 512,                     // classic UDP DNS ceiling
            4 => 1232,                    // EDNS0 flag-day safe payload
            5 => 4096,                    // large DNSSEC payload
            _ => MIN_DNS_MESSAGE_LEN + (rng.next_range(2048) as usize),
        };
        let msg_id = if i == 0 {
            0u16
        } else if i == 1 {
            0xFFFFu16
        } else {
            rng.next_u16()
        };

        let query = build_random_dns_query(&mut rng, len, msg_id);

        // 1. Unpadded RFC 4648 base64url round-trip property.
        let b64 = base64url_encode(&query);
        assert!(
            !b64.contains('=') && !b64.contains('+') && !b64.contains('/'),
            "iter={i}: non-RFC8484 base64url characters emitted"
        );
        assert_eq!(base64url_decode(&b64).expect("decode b64url"), query);

        // 2. RFC 8484 DoH GET round-trip.
        let doh_get = encode_doh_get("dns.sexnet.local", "/dns-query", &query)
            .expect("encode_doh_get");
        let dec_get = decode_doh_request(&doh_get).expect("decode_doh_get");
        assert_eq!(dec_get.method, DohMethod::Get);
        assert_eq!(dec_get.host, "dns.sexnet.local");
        assert_eq!(dec_get.path, "/dns-query");
        assert_eq!(dec_get.dns_wire, query);

        // 3. RFC 8484 DoH POST round-trip.
        let doh_post = encode_doh_post("dns.sexnet.local", "/dns-query", &query)
            .expect("encode_doh_post");
        let dec_post = decode_doh_request(&doh_post).expect("decode_doh_post");
        assert_eq!(dec_post.method, DohMethod::Post);
        assert_eq!(dec_post.host, "dns.sexnet.local");
        assert_eq!(dec_post.path, "/dns-query");
        assert_eq!(dec_post.dns_wire, query);

        // 4. RFC 8484 DoH HTTP 200 response round-trip (with Cache-Control max-age).
        let max_age = if i % 2 == 0 {
            Some((rng.next_u32() % 3600) + 1)
        } else {
            None
        };
        let resp_bytes =
            encode_doh_response(200, &query, max_age).expect("encode_doh_response");
        let dec_resp = decode_doh_response(&resp_bytes).expect("decode_doh_response");
        assert_eq!(dec_resp.status, 200);
        assert_eq!(dec_resp.cache_max_age_secs, max_age);
        assert_eq!(dec_resp.dns_wire, query);

        // 5. RFC 9250 DoQ zero-id -> encode -> fragmented stream parse -> restore-id round-trip.
        let mut doq_wire = query.clone();
        let saved_id = zero_dns_message_id(&mut doq_wire).expect("zero_dns_message_id");
        assert_eq!(saved_id, msg_id);
        assert_eq!(&doq_wire[0..2], &[0, 0]);

        let framed = encode_doq_message(&doq_wire).expect("encode_doq_message");
        assert_eq!(framed.len(), 2 + query.len());

        // Single-shot decode
        let (single_msg, consumed) = decode_doq_message(&framed).expect("decode_doq_message");
        assert_eq!(consumed, framed.len());
        assert_eq!(single_msg, doq_wire);

        // Incremental fragmented QUIC stream parse (random chunk sizes 1..=19 bytes).
        let mut parser = DoqStreamParser::new();
        let mut offset = 0usize;
        let mut parsed: Option<Vec<u8>> = None;
        while offset < framed.len() {
            let chunk_len = (1 + rng.next_range(19) as usize).min(framed.len() - offset);
            parser.push(&framed[offset..offset + chunk_len]);
            offset += chunk_len;
            if let Some(msg) = parser.next_message().expect("incremental next_message") {
                assert!(parsed.is_none(), "unexpected second message");
                parsed = Some(msg);
            }
        }
        assert_eq!(parser.buffered_len(), 0);
        let mut recovered = parsed.expect("must emit complete DoQ message");
        restore_dns_message_id(&mut recovered, saved_id).expect("restore_dns_message_id");
        assert_eq!(recovered, query);
    }

    // Wire-safety negative checks: short messages, CRLF injection, padded base64url, bad Content-Type.
    assert_eq!(
        encode_doh_post("dns.example", "/dns-query", &[0u8; 11]),
        Err(DnsTransportError::MessageTooShort)
    );
    assert_eq!(
        encode_doh_get("evil.example\r\nX-Injected: 1", "/dns-query", &[0u8; 12]),
        Err(DnsTransportError::InvalidHostOrPath)
    );
    assert_eq!(
        encode_doh_post("dns.example", "/dns-query HTTP/1.1\r\n", &[0u8; 12]),
        Err(DnsTransportError::InvalidHostOrPath)
    );
    assert_eq!(
        base64url_decode("AAAA="),
        Err(DnsTransportError::PaddingNotAllowed)
    );
    assert_eq!(
        base64url_decode("AB"), // trailing 4 bits non-zero -> non-canonical
        Err(DnsTransportError::NonCanonicalBase64Url)
    );
    let bad_ct = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 12\r\n\r\n0123456789ab";
    assert_eq!(
        decode_doh_response(bad_ct),
        Err(DnsTransportError::InvalidContentType)
    );
    let bad_status = b"HTTP/1.1 503 Service Unavailable\r\nContent-Type: application/dns-message\r\nContent-Length: 12\r\n\r\n0123456789ab";
    assert_eq!(
        decode_doh_response(bad_status),
        Err(DnsTransportError::HttpStatus(503))
    );
}

#[test]
fn proof_doq_mandatory_msg_id_zero_enforcement() {
    let mut rng = SplitMix64::new(0x9250_0000_0001_0005);

    // Explicitly test boundary non-zero IDs plus 95 random non-zero IDs (100 total).
    let edge_ids: [u16; 5] = [0x0001, 0x0080, 0x0100, 0x8000, 0xFFFF];
    for i in 0..100usize {
        let non_zero_id = if i < edge_ids.len() {
            edge_ids[i]
        } else {
            let mut v = rng.next_u16();
            if v == 0 {
                v = 1;
            }
            v
        };

        let query = build_random_dns_query(&mut rng, 32, non_zero_id);

        // 1. Outbound DoQ encoder MUST reject any non-zero DNS Message ID.
        assert_eq!(
            encode_doq_message(&query),
            Err(DnsTransportError::NonZeroDoqMessageId(non_zero_id)),
            "encode_doq_message accepted non-zero msg_id={non_zero_id:#06x}"
        );

        // 2. Inbound DoQ decoder and stream parser MUST reject wire frames with non-zero msg_id.
        let mut raw_frame = Vec::with_capacity(2 + query.len());
        raw_frame.extend_from_slice(&(query.len() as u16).to_be_bytes());
        raw_frame.extend_from_slice(&query);

        assert_eq!(
            decode_doq_message(&raw_frame),
            Err(DnsTransportError::NonZeroDoqMessageId(non_zero_id)),
            "decode_doq_message accepted non-zero msg_id={non_zero_id:#06x}"
        );

        let mut parser = DoqStreamParser::new();
        parser.push(&raw_frame);
        assert_eq!(
            parser.next_message(),
            Err(DnsTransportError::NonZeroDoqMessageId(non_zero_id)),
            "DoqStreamParser accepted non-zero msg_id={non_zero_id:#06x}"
        );
    }
}

#[test]
fn proof_doh_doq_circuit_breaker_failover_and_recovery() {
    let mut pipe = SexNetPipeline::new(0, 0, 0);

    // Primary (prio 0): DoQ; Secondary (prio 1): DoH-POST; Tertiary (prio 2): DoH-GET.
    pipe.add_dns_upstream(UpstreamServer::new(
        1,
        "doq.primary.sexnet",
        "",
        DOQ_DEFAULT_PORT,
        UpstreamProtocol::DoQ,
        0,
    ));
    pipe.add_dns_upstream(UpstreamServer::new(
        2,
        "doh.secondary.sexnet",
        "/dns-query",
        DOH_DEFAULT_PORT,
        UpstreamProtocol::DoHPost,
        1,
    ));
    pipe.add_dns_upstream(UpstreamServer::new(
        3,
        "doh.tertiary.sexnet",
        "/dns-query",
        DOH_DEFAULT_PORT,
        UpstreamProtocol::DoHGet,
        2,
    ));

    let mut rng = SplitMix64::new(0xCB01_FA11_07E2_0006);
    let query = build_random_dns_query(&mut rng, 40, 0xCAFE);

    // 1. Primary fails on first attempt -> transitions to Degraded, pipeline fails over to Secondary (DoH-POST).
    let ans1 = pipe
        .resolve_dns_with_failover(&query, 1_000, |framed| {
            if framed.upstream_id == 1 {
                // Verify DoQ query was zeroed on wire before failing.
                let (inner, _) = decode_doq_message(&framed.framed_bytes).unwrap();
                assert_eq!(&inner[0..2], &[0, 0]);
                Err(DnsTransportError::Incomplete { needed: 1 })
            } else {
                assert_eq!(framed.upstream_id, 2);
                let dec = decode_doh_request(&framed.framed_bytes).unwrap();
                let resp = encode_doh_response(200, &dec.dns_wire, Some(300)).unwrap();
                Ok((resp, 8_000))
            }
        })
        .expect("must fail over to secondary");

    assert_eq!(ans1.upstream_idx, 1);
    assert_eq!(ans1.protocol, UpstreamProtocol::DoHPost);
    assert_eq!(ans1.dns_wire, query);
    assert_eq!(ans1.cache_max_age_secs, Some(300));
    assert_eq!(pipe.stats().doh_doq_failovers, 1);
    assert_eq!(
        pipe.dns_resolver.servers()[0].health,
        UpstreamHealth::Degraded
    );

    // 2. Push Primary to CircuitOpen (3 consecutive failures total: 1 already + 2 more).
    pipe.record_dns_failure(0, 1_100);
    assert_eq!(
        pipe.dns_resolver.servers()[0].health,
        UpstreamHealth::Degraded
    );
    pipe.record_dns_failure(0, 1_200);
    assert_eq!(
        pipe.dns_resolver.servers()[0].health,
        UpstreamHealth::CircuitOpen
    );
    let backoff_until = pipe.dns_resolver.servers()[0].backoff_until_ms;
    assert_eq!(backoff_until, 1_200 + pipe.dns_resolver.base_backoff_ms);

    // While circuit is open (before backoff_until), Primary is completely excluded from failover_order.
    let order_open = pipe.dns_resolver.failover_order(backoff_until - 1);
    assert_eq!(order_open, vec![1, 2]);

    // 3. Trip Secondary and Tertiary into CircuitOpen too -> NoAvailableDnsUpstream.
    for _ in 0..3 {
        pipe.record_dns_failure(1, 1_300);
        pipe.record_dns_failure(2, 1_300);
    }
    let none_err = pipe
        .resolve_dns_with_failover(&query, 1_500, |_| {
            panic!("exchange closure must not be called when all circuits are open")
        })
        .unwrap_err();
    assert_eq!(none_err, PipelineError::NoAvailableDnsUpstream);

    // 4. After Primary's backoff expires, Primary becomes eligible as half-open and recovers on success.
    let ans_recovered = pipe
        .resolve_dns_with_failover(&query, backoff_until, |framed| {
            assert_eq!(framed.upstream_id, 1);
            let (inner, _) = decode_doq_message(&framed.framed_bytes).unwrap();
            let resp = encode_doq_message(&inner).unwrap();
            Ok((resp, 5_000))
        })
        .expect("half-open primary must recover");

    assert_eq!(ans_recovered.upstream_idx, 0);
    assert_eq!(ans_recovered.protocol, UpstreamProtocol::DoQ);
    // Original msg_id (0xCAFE) must be restored on the DoQ response!
    assert_eq!(ans_recovered.dns_wire, query);
    assert_eq!(pipe.dns_resolver.servers()[0].health, UpstreamHealth::Healthy);
    assert_eq!(pipe.dns_resolver.servers()[0].consecutive_failures, 0);
    assert_eq!(pipe.dns_resolver.servers()[0].ewma_rtt_us, 5_000);

    // 5. Verify exponential backoff ceiling on UpstreamResolverState directly.
    let mut resolver = UpstreamResolverState::new();
    resolver.add_server(UpstreamServer::new(
        10,
        "backoff.test",
        "/dns-query",
        DOH_DEFAULT_PORT,
        UpstreamProtocol::DoHPost,
        0,
    ));
    for step in 0..12u64 {
        resolver.record_failure(0, 10_000 + step);
        let s = &resolver.servers()[0];
        if s.health == UpstreamHealth::CircuitOpen {
            let delta = s.backoff_until_ms - (10_000 + step);
            assert!(
                delta <= resolver.max_backoff_ms,
                "backoff exceeded max_backoff_ms: {delta}"
            );
        }
    }
    let final_s = &resolver.servers()[0];
    assert_eq!(final_s.health, UpstreamHealth::CircuitOpen);
    assert_eq!(final_s.backoff_until_ms - 10_011, resolver.max_backoff_ms);
}
