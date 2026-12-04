// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Wave 36 Live Plumbing Modules
// ---------------------------------------------------------------------------
#[allow(dead_code, unused_imports)]
#[path = "../../servers/sexnet/src/kaleidoscope_transport.rs"]
mod kaleidoscope_transport;

#[allow(dead_code)]
#[path = "../../servers/sexdisplay/src/webgpu_surface_bridge.rs"]
mod webgpu_surface_bridge;

#[allow(dead_code)]
#[path = "../../servers/sexbell/src/webrtc_voice_bridge.rs"]
mod webrtc_voice_bridge;

#[allow(dead_code)]
#[path = "../../servers/sexfiles/src/web_storage_store.rs"]
mod web_storage_store;

use kaleidoscope_transport::{
    AlpnProtocol, DnsProtocol, IpAddr, KaleidoscopeNetBridge, OriginKey, OriginTrust,
    TransportError, TransportQoSClass,
};
use web_storage_store::{StorageBucketKind, WebStorageError, WebStorageVault};
use webgpu_surface_bridge::{
    BufferBacking, DamageRect, Hdr10Metadata, SurfaceFormat, SurfaceProducerKind,
    SurfaceSwapchainRegistry, SwapchainError, SwapchainSurfaceConfig, SyncFence, VrrTargetRate,
};
use webrtc_voice_bridge::{
    Q15Quantum, ShutterState, VoiceBridgeError, WebRtcVoiceBridge, SILENT_QUANTUM,
    WEBRTC_QUANTUM_SAMPLES,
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

    fn next_i16(&mut self) -> i16 {
        i16::from_le_bytes([self.next_u8(), self.next_u8()])
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn fuzz_sexnet_kaleidoscope_transport(c: &mut ByteCursor<'_>) {
    let max_conns = usize::from(c.next_u8() % 6) + 1;
    let init_win = u32::from(c.next_u16().max(64));
    let mut bridge = KaleidoscopeNetBridge::new(max_conns, init_win);

    // 1. Security Invariant: SSRF private / loopback / link-local / cloud metadata IP blocking.
    let ssrf_private_ips = [
        IpAddr::v4(127, 0, 0, c.next_u8().max(1)),
        IpAddr::v4(10, c.next_u8(), c.next_u8(), c.next_u8()),
        IpAddr::v4(172, 16 + (c.next_u8() % 16), c.next_u8(), c.next_u8()),
        IpAddr::v4(192, 168, c.next_u8(), c.next_u8()),
        IpAddr::v4(100, 64 + (c.next_u8() % 64), c.next_u8(), c.next_u8()),
        IpAddr::v4(169, 254, c.next_u8() % 168, c.next_u8()),
        IpAddr::v4(0, 0, 0, 0),
        IpAddr::v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
        // IPv4-mapped IPv6 loopback ::ffff:127.0.0.1
        IpAddr::v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 127, 0, 0, 1]),
        // IPv6 link-local fe80::1
        IpAddr::v6([0xFE, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
        // IPv6 ULA fc00::1
        IpAddr::v6([0xFD, 0x12, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
    ];
    for ip in ssrf_private_ips {
        assert!(ip.is_ssrf_blocked(), "private/internal IP {ip:?} must be SSRF-blocked");
        let res = bridge
            .egress_policy
            .check_egress("untrusted.web.example", ip, OriginTrust::UntrustedWeb);
        assert!(
            matches!(
                res,
                Err(TransportError::SsrfPrivateIpBlocked(_))
                    | Err(TransportError::SsrfMetadataBlocked(_))
            ),
            "UntrustedWeb must be blocked from private/internal IP {ip:?}, got {res:?}"
        );
    }

    // Cloud metadata IPs must be blocked even for CollarAllowlisted when block_metadata_always=true.
    let metadata_ips = [
        IpAddr::v4(169, 254, 169, 254),
        IpAddr::v4(100, 100, 100, 200),
        IpAddr::v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 169, 254, 169, 254]),
        IpAddr::v6([0xFD, 0x00, 0x0E, 0xC2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0x54]),
    ];
    for ip in metadata_ips {
        assert!(ip.is_cloud_metadata());
        let res_untrusted =
            bridge
                .egress_policy
                .check_egress("meta.example", ip, OriginTrust::UntrustedWeb);
        assert_eq!(res_untrusted, Err(TransportError::SsrfMetadataBlocked(ip)));
        let res_collar =
            bridge
                .egress_policy
                .check_egress("meta.example", ip, OriginTrust::CollarAllowlisted);
        assert_eq!(res_collar, Err(TransportError::SsrfMetadataBlocked(ip)));
    }

    // Test arbitrary fuzzed IPv4 / IPv6 address through open_stream SSRF gate.
    let fuzzed_ip = if c.next_bool() {
        IpAddr::v4(c.next_u8(), c.next_u8(), c.next_u8(), c.next_u8())
    } else {
        let mut octets = [0u8; 16];
        for b in &mut octets {
            *b = c.next_u8();
        }
        IpAddr::v6(octets)
    };
    bridge.cache_dns_positive("fuzz.example", vec![fuzzed_ip], DnsProtocol::DoH, 30_000, 1_000);
    let open_res = bridge.open_stream(
        OriginKey::https("fuzz.example"),
        OriginTrust::UntrustedWeb,
        TransportQoSClass::InteractiveDocument,
        AlpnProtocol::Http3,
        1_000,
    );
    if fuzzed_ip.is_ssrf_blocked() {
        assert!(
            matches!(
                open_res,
                Err(TransportError::SsrfPrivateIpBlocked(_))
                    | Err(TransportError::SsrfMetadataBlocked(_))
            ),
            "open_stream must reject SSRF-blocked fuzzed IP {fuzzed_ip:?}"
        );
    } else {
        assert!(open_res.is_ok());
    }

    // 2. Drive fuzzed DNS cache, connection pooling/coalescing, flow control, and QoS scheduling.
    let public_ip = IpAddr::v4(93, 184, 216, 34);
    bridge.cache_dns_positive("cdn.sexos.example", vec![public_ip], DnsProtocol::DoQ, 60_000, 1_000);
    bridge.cache_dns_positive("assets.sexos.example", vec![public_ip], DnsProtocol::DoH, 60_000, 1_000);
    bridge.cache_dns_negative("nx.sexos.example", DnsProtocol::DoH, Some(5_000), 1_000);

    let mut now_ms = 1_000u64;
    let mut open_streams: Vec<u64> = Vec::new();

    let steps = usize::from(c.next_u8() % 18) + 2;
    for _ in 0..steps {
        now_ms = now_ms.saturating_add(u64::from(c.next_u16() % 4_000) + 1);
        let now_us = now_ms.saturating_mul(1_000);

        match c.next_u8() % 10 {
            0 => {
                let host = match c.next_u8() % 3 {
                    0 => "cdn.sexos.example",
                    1 => "assets.sexos.example",
                    _ => "nx.sexos.example",
                };
                let qos = match c.next_u8() % 4 {
                    0 => TransportQoSClass::InteractiveDocument,
                    1 => TransportQoSClass::Subresource,
                    2 => TransportQoSClass::Media4K60,
                    _ => TransportQoSClass::BackgroundFetch,
                };
                let alpn = match c.next_u8() % 3 {
                    0 => AlpnProtocol::Http3,
                    1 => AlpnProtocol::Http2,
                    _ => AlpnProtocol::Http11,
                };
                if let Ok(sid) = bridge.open_stream(
                    OriginKey::https(host),
                    OriginTrust::UntrustedWeb,
                    qos,
                    alpn,
                    now_ms,
                ) {
                    open_streams.push(sid);
                }
            }
            1 => {
                let _ = bridge.authorize_coalescing(1, "assets.sexos.example");
            }
            2 => {
                if let Some(&sid) = open_streams.get(usize::from(c.next_u8()) % open_streams.len().max(1)) {
                    let payload = c.next_bytes(128);
                    let _ = bridge.send_on_stream(sid, payload, now_us);
                }
            }
            3 => {
                if let Some(&sid) = open_streams.get(usize::from(c.next_u8()) % open_streams.len().max(1)) {
                    let inc = u32::from(c.next_u16());
                    let _ = bridge.grant_send_window(sid, inc);
                }
            }
            4 => {
                let _ = bridge.poll_next_egress_frame(now_us);
            }
            5 => {
                if let Some(&sid) = open_streams.get(usize::from(c.next_u8()) % open_streams.len().max(1)) {
                    let data = c.next_bytes(96);
                    let _ = bridge.deliver_inbound(sid, data);
                }
            }
            6 => {
                if let Some(&sid) = open_streams.get(usize::from(c.next_u8()) % open_streams.len().max(1)) {
                    let _ = bridge.read_stream(sid, usize::from(c.next_u8()) + 1);
                }
            }
            7 => {
                if !open_streams.is_empty() {
                    let idx = usize::from(c.next_u8()) % open_streams.len();
                    let sid = open_streams.swap_remove(idx);
                    if c.next_bool() {
                        let _ = bridge.close_stream(sid, now_ms);
                    } else {
                        let _ = bridge.reset_stream(sid, u32::from(c.next_u8()), now_ms);
                    }
                }
            }
            8 => {
                let _ = bridge.evict_idle_connections(now_ms);
            }
            _ => {
                let _ = bridge.dns_cache.purge_expired(now_ms);
            }
        }
    }

    let _ = bridge.stats();
}

fn fuzz_sexdisplay_webgpu_surface_bridge(c: &mut ByteCursor<'_>) {
    let quota = usize::from(c.next_u8() % 4) + 1;
    let mut reg = SurfaceSwapchainRegistry::with_client_quota(quota);

    // 1. Fuzz config validation with arbitrary dimensions, format, stride, and HDR10 metadata.
    let fmt = match c.next_u8() % 4 {
        0 => SurfaceFormat::Bgra8UnormSrgb,
        1 => SurfaceFormat::Rgba16Float,
        2 => SurfaceFormat::Nv12,
        _ => SurfaceFormat::P010Hdr10,
    };
    let producer = match c.next_u8() % 3 {
        0 => SurfaceProducerKind::WebGpu,
        1 => SurfaceProducerKind::WebGl2,
        _ => SurfaceProducerKind::VideoFrame,
    };
    let vrr = match c.next_u8() % 3 {
        0 => VrrTargetRate::Hz60,
        1 => VrrTargetRate::Hz120,
        _ => VrrTargetRate::Hz240,
    };
    let raw_hdr = if c.next_bool() {
        Some(Hdr10Metadata::new(c.next_u16(), c.next_u16(), c.next_bool()))
    } else {
        None
    };
    let fuzz_cfg = SwapchainSurfaceConfig {
        client_id: u32::from(c.next_u8() % 4) + 1,
        producer,
        width: u32::from(c.next_u16()),
        height: u32::from(c.next_u16()),
        stride_bytes: u32::from(c.next_u16()),
        format: fmt,
        vrr_target: vrr,
        hdr10: raw_hdr,
    };
    let backing_sz = u64::from(c.next_u32());
    let fuzz_backings = [
        BufferBacking::Shm {
            handle_id: u64::from(c.next_u8()),
            offset_bytes: u64::from(c.next_u16()),
            size_bytes: backing_sz,
        },
        BufferBacking::Shm {
            handle_id: u64::from(c.next_u8()) + 10,
            offset_bytes: 0,
            size_bytes: backing_sz,
        },
        BufferBacking::DmaBuf {
            fd_id: u64::from(c.next_u8()) + 20,
            modifier: u64::from(c.next_u32()),
            offset_bytes: 0,
            size_bytes: backing_sz,
        },
    ];
    let _ = reg.create_surface(fuzz_cfg, fuzz_backings);

    // 2. Create a valid surface and strictly assert fence monotonicity across fuzzed steps.
    let valid_w = (u32::from(c.next_u8() % 8) + 1) * 64;
    let valid_h = (u32::from(c.next_u8() % 8) + 1) * 64;
    let valid_fmt = if c.next_bool() {
        SurfaceFormat::Bgra8UnormSrgb
    } else {
        SurfaceFormat::P010Hdr10
    };
    let valid_stride = valid_fmt.min_aligned_stride_bytes(valid_w).unwrap();
    let req_bytes = valid_fmt
        .required_buffer_bytes(valid_h, valid_stride)
        .unwrap();
    let valid_hdr = if valid_fmt == SurfaceFormat::P010Hdr10 {
        Some(Hdr10Metadata::new(1000, 400, true))
    } else {
        None
    };
    let valid_cfg = SwapchainSurfaceConfig {
        client_id: 99,
        producer: SurfaceProducerKind::WebGpu,
        width: valid_w,
        height: valid_h,
        stride_bytes: valid_stride,
        format: valid_fmt,
        vrr_target: vrr,
        hdr10: valid_hdr,
    };
    let valid_backings = [
        BufferBacking::DmaBuf {
            fd_id: 1000,
            modifier: 1,
            offset_bytes: 0,
            size_bytes: req_bytes,
        },
        BufferBacking::DmaBuf {
            fd_id: 1001,
            modifier: 1,
            offset_bytes: 0,
            size_bytes: req_bytes,
        },
        BufferBacking::DmaBuf {
            fd_id: 1002,
            modifier: 1,
            offset_bytes: 0,
            size_bytes: req_bytes,
        },
    ];
    let sid = reg
        .create_surface(valid_cfg, valid_backings)
        .expect("valid swapchain surface must register");

    // Invariant: fence seq == 0 must always be rejected.
    let s0 = reg.acquire_back_buffer(sid).unwrap();
    assert_eq!(
        reg.present_with_fence(sid, s0, SyncFence::new(0, 1_000), &[], None),
        Err(SwapchainError::InvalidFenceSequence),
        "fence seq 0 must always be rejected"
    );

    let mut last_seq = 0u64;
    let mut last_ts = 0u64;
    let mut acquired_slots: Vec<usize> = vec![s0];

    let steps = usize::from(c.next_u8() % 18) + 4;
    for _ in 0..steps {
        match c.next_u8() % 5 {
            0 => {
                if let Ok(slot) = reg.acquire_back_buffer(sid) {
                    acquired_slots.push(slot);
                }
            }
            1 | 2 => {
                if let Some(slot) = acquired_slots.first().copied() {
                    let attempt_seq = if c.next_bool() {
                        last_seq.saturating_add(u64::from(c.next_u8() % 4) + 1)
                    } else {
                        // Deliberately stale or equal sequence
                        last_seq.saturating_sub(u64::from(c.next_u8() % 3))
                    };
                    let attempt_ts = if c.next_bool() {
                        last_ts.saturating_add(u64::from(c.next_u16()))
                    } else {
                        last_ts.saturating_sub(u64::from(c.next_u8()) + 1)
                    };

                    let dmg_count = usize::from(c.next_u8() % 20);
                    let mut damage = Vec::with_capacity(dmg_count);
                    for _ in 0..dmg_count {
                        damage.push(DamageRect::new(
                            i32::from(c.next_i16()),
                            i32::from(c.next_i16()),
                            u32::from(c.next_u16()),
                            u32::from(c.next_u16()),
                        ));
                    }

                    let res = reg.present_with_fence(
                        sid,
                        slot,
                        SyncFence::new(attempt_seq, attempt_ts),
                        &damage,
                        None,
                    );
                    if attempt_seq == 0 {
                        assert_eq!(res, Err(SwapchainError::InvalidFenceSequence));
                    } else if last_seq > 0 && attempt_seq <= last_seq {
                        assert_eq!(
                            res,
                            Err(SwapchainError::NonMonotonicFence {
                                attempted: attempt_seq,
                                last_accepted: last_seq,
                            }),
                            "non-monotonic fence seq must be rejected"
                        );
                    } else if last_seq > 0 && attempt_ts < last_ts {
                        assert_eq!(
                            res,
                            Err(SwapchainError::NonMonotonicTimestamp {
                                attempted_us: attempt_ts,
                                last_us: last_ts,
                            }),
                            "non-monotonic fence timestamp must be rejected"
                        );
                    } else {
                        let receipt = res.expect("valid monotonic fence must succeed");
                        assert_eq!(receipt.fence.seq, attempt_seq);
                        assert!(receipt.fence.seq > last_seq);
                        assert!(receipt.fence.submitted_us >= last_ts);
                        last_seq = attempt_seq;
                        last_ts = attempt_ts;
                        acquired_slots.remove(0);
                    }
                }
            }
            3 => {
                let _ = reg.retire_front_buffer(sid);
            }
            _ => {
                if let Some(surf) = reg.get_mut(sid) {
                    let next_vrr = match c.next_u8() % 3 {
                        0 => VrrTargetRate::Hz60,
                        1 => VrrTargetRate::Hz120,
                        _ => VrrTargetRate::Hz240,
                    };
                    surf.set_vrr_target(next_vrr);
                }
            }
        }
    }

    let _ = reg.destroy_surface(sid);
}

fn build_fuzzed_quantum(c: &mut ByteCursor<'_>) -> Q15Quantum {
    let base = c.next_i16();
    let step = c.next_i16();
    let mut q = SILENT_QUANTUM;
    for (i, sample) in q.iter_mut().enumerate() {
        *sample = base.wrapping_add(step.wrapping_mul(i as i16));
    }
    q
}

fn fuzz_sexbell_webrtc_voice_bridge(c: &mut ByteCursor<'_>) {
    let max_tabs = usize::from(c.next_u8() % 6) + 1;
    let ring_quanta = usize::from(c.next_u8() % 8) + 2;
    let init_shutter = if c.next_bool() {
        ShutterState::Open
    } else {
        ShutterState::Closed
    };
    let mut bridge = WebRtcVoiceBridge::new(max_tabs, ring_quanta, init_shutter);
    let mut active_tabs: Vec<u64> = Vec::new();

    let steps = usize::from(c.next_u8() % 18) + 4;
    for _ in 0..steps {
        match c.next_u8() % 9 {
            0 => {
                let tid = u64::from(c.next_u8() % 8) + 1;
                if bridge.open_tab(tid).is_ok() {
                    active_tabs.push(tid);
                }
            }
            1 => {
                if !active_tabs.is_empty() {
                    let idx = usize::from(c.next_u8()) % active_tabs.len();
                    let tid = active_tabs.swap_remove(idx);
                    let _ = bridge.close_tab(tid);
                }
            }
            2 => {
                if let Some(&tid) = active_tabs.get(usize::from(c.next_u8()) % active_tabs.len().max(1)) {
                    let _ = bridge.set_tab_volume_q15(tid, c.next_u16());
                    let _ = bridge.set_tab_render_muted(tid, c.next_bool());
                    let _ = bridge.set_tab_capture_muted(tid, c.next_bool());
                }
            }
            3 => {
                if let Some(&tid) = active_tabs.get(usize::from(c.next_u8()) % active_tabs.len().max(1)) {
                    let q = build_fuzzed_quantum(c);
                    let _ = bridge.push_tab_render(tid, &q);
                }
            }
            4 => {
                let locked = c.next_bool();
                bridge.set_collar_hardware_lock(locked);
                if locked {
                    assert!(bridge.mic_shutter().is_closed());
                    assert_eq!(
                        bridge.set_shutter_state(ShutterState::Open),
                        Err(VoiceBridgeError::HardwareShutterLocked),
                        "software must not reopen Collar-locked hardware mic shutter"
                    );
                }
            }
            5 => {
                let next = if c.next_bool() {
                    ShutterState::Open
                } else {
                    ShutterState::Closed
                };
                let res = bridge.set_shutter_state(next);
                if matches!(next, ShutterState::Open) && bridge.mic_shutter().is_collar_locked() {
                    assert_eq!(res, Err(VoiceBridgeError::HardwareShutterLocked));
                } else {
                    assert!(res.is_ok());
                }
            }
            6 | 7 => {
                let mut hot_mic = build_fuzzed_quantum(c);
                // Ensure non-zero mic energy so shutter zeroing is meaningfully tested.
                hot_mic[0] = hot_mic[0].max(1234);
                let ext = if c.next_bool() {
                    Some(build_fuzzed_quantum(c))
                } else {
                    None
                };
                let mut stereo = [[0i16; 2]; WEBRTC_QUANTUM_SAMPLES];
                let res = bridge.process_duplex_into_stereo(&hot_mic, ext.as_ref(), &mut stereo);
                if bridge.mic_shutter().is_closed() {
                    assert!(res.shutter_closed);
                    assert_eq!(
                        res.gated_mic_q15, SILENT_QUANTUM,
                        "closed hardware shutter must overwrite mic capture with bit-exact 0 silence"
                    );
                }
            }
            _ => {
                if let Some(&tid) = active_tabs.get(usize::from(c.next_u8()) % active_tabs.len().max(1)) {
                    if let Ok(aec) = bridge.pop_tab_capture_aec(tid) {
                        if bridge.mic_shutter().is_closed() {
                            assert!(aec.shutter_closed);
                            assert_eq!(
                                aec.near_end_mic_q15, SILENT_QUANTUM,
                                "tab capture popped while shutter closed must be bit-exact 0 silence"
                            );
                        }
                    }
                }
            }
        }
    }

    // Explicit end-of-run hardware shutter purge invariant check.
    if active_tabs.is_empty() {
        let _ = bridge.open_tab(42);
        active_tabs.push(42);
    }
    let hot_mic = [16_384i16; WEBRTC_QUANTUM_SAMPLES];
    bridge.set_collar_hardware_lock(true);
    let mix = bridge.process_duplex_quantum(&hot_mic, None);
    assert!(mix.shutter_closed);
    assert_eq!(mix.gated_mic_q15, SILENT_QUANTUM);
    for &tid in &active_tabs {
        let aec = bridge.pop_tab_capture_aec(tid).unwrap();
        assert_eq!(aec.near_end_mic_q15, SILENT_QUANTUM);
    }
    let _ = bridge.stats();
}

fn fuzz_sexfiles_web_storage_store(c: &mut ByteCursor<'_>) {
    let mut master_key = [0u8; 32];
    for b in &mut master_key {
        *b = c.next_u8();
    }
    let global_cap = u64::from(c.next_u16().max(512)) * 4;
    let origin_cap = u64::from(c.next_u16().max(256)) * 2;
    let mut vault = WebStorageVault::new(master_key, global_cap, origin_cap);

    let origins = ["https://app.sexos.example", "https://media.sexos.example", "https://docs.sexos.example"];
    let buckets = [
        StorageBucketKind::IndexedDb,
        StorageBucketKind::HttpCache,
        StorageBucketKind::CacheStorage,
        StorageBucketKind::Opfs,
    ];

    // 1. Security Invariant: AEAD tamper detection + cryptographic clear_site_data shred.
    let secret_payload = {
        let mut p = c.next_bytes(96).to_vec();
        if p.is_empty() {
            p.extend_from_slice(b"sexos-webstorage-secret-token");
        }
        p
    };
    let origin_a = origins[0];
    let key_a = "session-key";
    if vault
        .put(origin_a, StorageBucketKind::IndexedDb, key_a, &secret_payload)
        .is_ok()
    {
        // Round-trip plaintext must match.
        let got = vault
            .get(origin_a, StorageBucketKind::IndexedDb, key_a)
            .expect("unmodified record must decrypt");
        assert_eq!(got, secret_payload);

        // Snapshot before tampering and before clear_site_data.
        let pre_clear_snapshot = vault
            .raw_record(origin_a, StorageBucketKind::IndexedDb, key_a)
            .unwrap()
            .clone();

        // Tamper ciphertext, tag, or nonce and assert AuthenticationFailed.
        let mut tampered = pre_clear_snapshot.clone();
        match c.next_u8() % 3 {
            0 => {
                if !tampered.ciphertext.is_empty() {
                    let idx = usize::from(c.next_u8()) % tampered.ciphertext.len();
                    tampered.ciphertext[idx] ^= c.next_u8() | 1;
                } else {
                    tampered.tag[0] ^= 0xFF;
                }
            }
            1 => {
                let idx = usize::from(c.next_u8()) % tampered.tag.len();
                tampered.tag[idx] ^= c.next_u8() | 1;
            }
            _ => {
                let idx = usize::from(c.next_u8()) % tampered.nonce.len();
                tampered.nonce[idx] ^= c.next_u8() | 1;
            }
        }
        assert_eq!(
            vault.open_raw_record(&tampered),
            Err(WebStorageError::AuthenticationFailed),
            "tampered AEAD record must always fail authentication"
        );

        // Cryptographic clear_site_data must rotate key epoch & render old ciphertext unrecoverable.
        let clear_rep = vault
            .clear_site_data(origin_a)
            .expect("clear_site_data on valid origin must succeed");
        assert!(clear_rep.new_key_epoch > clear_rep.previous_key_epoch);
        assert_eq!(
            vault.get(origin_a, StorageBucketKind::IndexedDb, key_a),
            Err(WebStorageError::NotFound)
        );
        assert!(
            matches!(
                vault.open_raw_record(&pre_clear_snapshot),
                Err(WebStorageError::KeyEpochMismatch { .. })
                    | Err(WebStorageError::AuthenticationFailed)
            ),
            "pre-clear ciphertext snapshot must be cryptographically unrecoverable after clear_site_data"
        );
    }

    // 2. Drive fuzzed multi-origin, multi-bucket quota & eviction operations.
    let steps = usize::from(c.next_u8() % 18) + 2;
    for _ in 0..steps {
        let origin = origins[usize::from(c.next_u8()) % origins.len()];
        let bucket = buckets[usize::from(c.next_u8()) % buckets.len()];
        let key = format!("k{}", c.next_u8() % 8);
        match c.next_u8() % 8 {
            0 | 1 => {
                let data = c.next_bytes(160);
                let _ = vault.put(origin, bucket, &key, data);
            }
            2 => {
                let _ = vault.get(origin, bucket, &key);
            }
            3 => {
                let _ = vault.delete(origin, bucket, &key);
            }
            4 => {
                let _ = vault.grant_persistent_storage(origin);
            }
            5 => {
                let _ = vault.revoke_persistent_storage(origin);
            }
            6 => {
                let _ = vault.evict_under_pressure(u64::from(c.next_u16()));
            }
            _ => {
                let _ = vault.set_origin_quota(origin, u64::from(c.next_u16().max(64)) * 2);
                let _ = vault.list_keys(origin, bucket);
            }
        }
    }

    // Exercise invalid empty origin / empty key rejection paths.
    let _ = vault.put("", StorageBucketKind::HttpCache, "k", b"x");
    let _ = vault.put(origins[0], StorageBucketKind::HttpCache, "", b"x");
    let _ = vault.stats();
    let _ = c.next_string(16);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 5 {
        0 => fuzz_sexnet_kaleidoscope_transport(&mut cursor),
        1 => fuzz_sexdisplay_webgpu_surface_bridge(&mut cursor),
        2 => fuzz_sexbell_webrtc_voice_bridge(&mut cursor),
        3 => fuzz_sexfiles_web_storage_store(&mut cursor),
        _ => {
            fuzz_sexnet_kaleidoscope_transport(&mut cursor);
            fuzz_sexdisplay_webgpu_surface_bridge(&mut cursor);
            fuzz_sexbell_webrtc_voice_bridge(&mut cursor);
            fuzz_sexfiles_web_storage_store(&mut cursor);
        }
    }
});
