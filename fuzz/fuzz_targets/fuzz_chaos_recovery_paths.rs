// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use alloc::vec::Vec;
use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Wave 40 L10: Adversarial Fault-Sequence & Chaos Recovery Fuzzer
//   - SexDisplay (servers/sexdisplay/src/webgpu_surface_bridge.rs)
//   - SexBell    (servers/sexbell/src/webrtc_voice_bridge.rs)
//   - SexFiles   (servers/sexfiles/src/web_storage_store.rs)
//   - SexNet     (servers/sexnet/src/kaleidoscope_transport.rs)
// ---------------------------------------------------------------------------

#[allow(dead_code, unused_imports)]
#[path = "../../servers/sexdisplay/src/webgpu_surface_bridge.rs"]
mod webgpu_surface_bridge;

#[allow(dead_code, unused_imports)]
#[path = "../../servers/sexbell/src/webrtc_voice_bridge.rs"]
mod webrtc_voice_bridge;

#[allow(dead_code, unused_imports)]
#[path = "../../servers/sexfiles/src/web_storage_store.rs"]
mod web_storage_store;

#[allow(dead_code, unused_imports)]
#[path = "../../servers/sexnet/src/kaleidoscope_transport.rs"]
mod kaleidoscope_transport;

use kaleidoscope_transport::{
    AlpnProtocol, DnsProtocol, IpAddr, KaleidoscopeNetBridge, OriginKey, OriginTrust,
    TransportError, TransportQoSClass,
};
use web_storage_store::{
    EncryptedBlobRecord, StorageBucketKind, WebStorageError, WebStorageVault, KEY_LEN,
};
use webgpu_surface_bridge::{
    BufferBacking, DamageRect, Hdr10Metadata, SurfaceFormat, SurfaceProducerKind,
    SurfaceSwapchainRegistry, SwapchainError, SwapchainSurfaceConfig, SyncFence, VrrTargetRate,
    TRIPLE_BUFFER_SLOTS,
};
use webrtc_voice_bridge::{
    ShutterState, VoiceBridgeError, WebRtcVoiceBridge, SILENT_QUANTUM, WEBRTC_QUANTUM_SAMPLES,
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

    fn next_u64(&mut self) -> u64 {
        u64::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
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
}

/// Mode 0: `SexDisplay` swapchain crash/restart, quota, damage-clip, & fence-monotonicity chaos.
fn fuzz_sexdisplay_chaos(c: &mut ByteCursor<'_>) {
    let quota = usize::from(c.next_u8() % 4) + 1;
    let mut reg = SurfaceSwapchainRegistry::with_client_quota(quota);
    let mut active_sids: Vec<u64> = Vec::new();
    let mut next_fd: u64 = 100;
    let mut now_us: u64 = 10_000;
    let mut fence_seq: u64 = 1;

    let steps = usize::from(c.next_u8() % 32) + 6;
    for _ in 0..steps {
        let op = c.next_u8() % 8;
        match op {
            0 => {
                // Create surface (mix of valid and adversarial configs).
                let client_id = u32::from(c.next_u8() % 3) + 1;
                let format = match c.next_u8() % 4 {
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
                let width = if c.next_bool() {
                    (u32::from(c.next_u8() % 8) + 1) * 64
                } else {
                    u32::from(c.next_u16() % 300) // includes 0 and odd dims
                };
                let height = if c.next_bool() {
                    (u32::from(c.next_u8() % 8) + 1) * 64
                } else {
                    u32::from(c.next_u16() % 300)
                };
                let stride_bytes = if c.next_bool() {
                    format.min_aligned_stride_bytes(width.max(1)).unwrap_or(256)
                } else {
                    u32::from(c.next_u16()) // intentionally unaligned or too small
                };
                let hdr10 = if c.next_bool() {
                    Some(Hdr10Metadata::new(
                        u16::from(c.next_u8()).saturating_mul(50),
                        u16::from(c.next_u8()).saturating_mul(25),
                        c.next_bool(),
                    ))
                } else {
                    None
                };
                let vrr_target = match c.next_u8() % 3 {
                    0 => VrrTargetRate::Hz60,
                    1 => VrrTargetRate::Hz120,
                    _ => VrrTargetRate::Hz240,
                };
                let cfg = SwapchainSurfaceConfig {
                    client_id,
                    producer,
                    width,
                    height,
                    stride_bytes,
                    format,
                    vrr_target,
                    hdr10,
                };
                let req = format
                    .required_buffer_bytes(height.max(2), stride_bytes.max(256))
                    .unwrap_or(65_536);
                let size = if c.next_bool() { req } else { req / 2 };
                let dup = c.next_u8() % 8 == 0;
                let fd0 = next_fd;
                let fd1 = if dup { fd0 } else { next_fd + 1 };
                let fd2 = next_fd + 2;
                next_fd += 3;
                let backings: [BufferBacking; TRIPLE_BUFFER_SLOTS] = [
                    BufferBacking::DmaBuf {
                        fd_id: fd0,
                        modifier: 0,
                        offset_bytes: 0,
                        size_bytes: size,
                    },
                    BufferBacking::DmaBuf {
                        fd_id: fd1,
                        modifier: 0,
                        offset_bytes: 0,
                        size_bytes: size,
                    },
                    BufferBacking::Shm {
                        handle_id: fd2,
                        offset_bytes: 0,
                        size_bytes: size,
                    },
                ];
                if let Ok(sid) = reg.create_surface(cfg, backings) {
                    active_sids.push(sid);
                    assert!(reg.client_surface_count(client_id) <= quota);
                }
            }
            1 => {
                // Acquire back buffer.
                if !active_sids.is_empty() {
                    let sid = active_sids[usize::from(c.next_u8()) % active_sids.len()];
                    let _ = reg.acquire_back_buffer(sid);
                }
            }
            2 => {
                // Present with monotonic or adversarial non-monotonic fence & damage rects.
                if !active_sids.is_empty() {
                    let sid = active_sids[usize::from(c.next_u8()) % active_sids.len()];
                    let slot = usize::from(c.next_u8() % 4); // includes invalid slot 3
                    let adversarial_fence = c.next_u8() % 5 == 0;
                    let fence = if adversarial_fence {
                        SyncFence::new(fence_seq.saturating_sub(1), now_us.saturating_sub(500))
                    } else {
                        fence_seq = fence_seq.saturating_add(1);
                        now_us = now_us.saturating_add(u64::from(c.next_u16() % 20_000) + 1);
                        SyncFence::new(fence_seq, now_us)
                    };
                    let rect_count = usize::from(c.next_u8() % 20);
                    let mut rects = Vec::with_capacity(rect_count);
                    for _ in 0..rect_count {
                        rects.push(DamageRect::new(
                            i32::from(c.next_u16() as i16),
                            i32::from(c.next_u16() as i16),
                            u32::from(c.next_u16()),
                            u32::from(c.next_u16()),
                        ));
                    }
                    let res = reg.present_with_fence(sid, slot, fence, &rects, None);
                    if let Ok(receipt) = res {
                        // Re-presenting the same slot immediately must fail.
                        let dup = reg.present_with_fence(
                            sid,
                            receipt.slot_index,
                            SyncFence::new(fence.seq + 1, fence.submitted_us + 1),
                            &[],
                            None,
                        );
                        assert!(matches!(dup, Err(SwapchainError::SlotAlreadyPresented(_))));
                    }
                }
            }
            3 => {
                // Retire front scanout buffer.
                if !active_sids.is_empty() {
                    let sid = active_sids[usize::from(c.next_u8()) % active_sids.len()];
                    let _ = reg.retire_front_buffer(sid);
                }
            }
            4 => {
                // Dynamic VRR tier switch (60/120/240 Hz).
                if !active_sids.is_empty() {
                    let sid = active_sids[usize::from(c.next_u8()) % active_sids.len()];
                    if let Some(surf) = reg.get_mut(sid) {
                        let rate = match c.next_u8() % 3 {
                            0 => VrrTargetRate::Hz60,
                            1 => VrrTargetRate::Hz120,
                            _ => VrrTargetRate::Hz240,
                        };
                        surf.set_vrr_target(rate);
                    }
                }
            }
            5 => {
                // Simulated client crash -> destroy surface and verify quota freed.
                if !active_sids.is_empty() {
                    let idx = usize::from(c.next_u8()) % active_sids.len();
                    let sid = active_sids.swap_remove(idx);
                    assert!(reg.destroy_surface(sid).is_ok());
                    assert!(matches!(
                        reg.destroy_surface(sid),
                        Err(SwapchainError::UnknownSurface(id)) if id == sid
                    ));
                }
            }
            6 => {
                // Simulated SexDisplay compositor crash & clean restart!
                reg = SurfaceSwapchainRegistry::with_client_quota(quota);
                active_sids.clear();
                assert_eq!(reg.total_surfaces(), 0);
            }
            _ => {
                // Unknown surface fault injection.
                let bogus_sid = c.next_u64();
                if reg.get(bogus_sid).is_none() {
                    assert_eq!(
                        reg.acquire_back_buffer(bogus_sid),
                        Err(SwapchainError::UnknownSurface(bogus_sid))
                    );
                }
            }
        }
    }
}

/// Mode 1: `SexBell` WebRTC voice bridge hardware-shutter & daemon restart chaos.
fn fuzz_sexbell_shutter_chaos(c: &mut ByteCursor<'_>) {
    let initial = if c.next_bool() {
        ShutterState::Open
    } else {
        ShutterState::Closed
    };
    let max_tabs = usize::from(c.next_u8() % 4) + 2;
    let mut bridge = WebRtcVoiceBridge::new(max_tabs, 4, initial);
    let mut open_tabs: Vec<u64> = Vec::new();
    let mut hw_locked = false;

    let steps = usize::from(c.next_u8() % 32) + 6;
    for _ in 0..steps {
        match c.next_u8() % 9 {
            0 => {
                let tab_id = u64::from(c.next_u8() % 6) + 1;
                if bridge.open_tab(tab_id).is_ok() {
                    open_tabs.push(tab_id);
                }
            }
            1 => {
                // Tab crash / close.
                if !open_tabs.is_empty() {
                    let idx = usize::from(c.next_u8()) % open_tabs.len();
                    let tid = open_tabs.swap_remove(idx);
                    let _ = bridge.close_tab(tid);
                }
            }
            2 => {
                // Toggle physical Collar hardware shutter lock.
                hw_locked = c.next_bool();
                bridge.set_collar_hardware_lock(hw_locked);
                if hw_locked {
                    assert!(bridge.mic_shutter().is_closed());
                    assert_eq!(
                        bridge.set_shutter_state(ShutterState::Open),
                        Err(VoiceBridgeError::HardwareShutterLocked),
                        "software must NEVER open a hardware-locked mic shutter"
                    );
                }
            }
            3 => {
                // Software shutter toggle request.
                let target = if c.next_bool() {
                    ShutterState::Open
                } else {
                    ShutterState::Closed
                };
                let res = bridge.set_shutter_state(target);
                if hw_locked && target == ShutterState::Open {
                    assert_eq!(res, Err(VoiceBridgeError::HardwareShutterLocked));
                }
            }
            4 => {
                // Push extreme Q15 render audio from a tab.
                if !open_tabs.is_empty() {
                    let tid = open_tabs[usize::from(c.next_u8()) % open_tabs.len()];
                    let sample = match c.next_u8() % 4 {
                        0 => i16::MAX,
                        1 => i16::MIN,
                        2 => 0,
                        _ => c.next_u16() as i16,
                    };
                    let q = [sample; WEBRTC_QUANTUM_SAMPLES];
                    let _ = bridge.push_tab_render(tid, &q);
                }
            }
            5 => {
                // Adjust per-tab volume & mute flags.
                if !open_tabs.is_empty() {
                    let tid = open_tabs[usize::from(c.next_u8()) % open_tabs.len()];
                    let _ = bridge.set_tab_volume_q15(tid, c.next_u16());
                    let _ = bridge.set_tab_render_muted(tid, c.next_bool());
                    let _ = bridge.set_tab_capture_muted(tid, c.next_bool());
                }
            }
            6 => {
                // Process full-duplex 2.67 ms quantum with LOUD non-zero mic signal.
                let mic_val = (c.next_u16() as i16) | 0x1234;
                let raw_mic = [mic_val; WEBRTC_QUANTUM_SAMPLES];
                let ext = if c.next_bool() {
                    Some([16_000i16; WEBRTC_QUANTUM_SAMPLES])
                } else {
                    None
                };
                let res = bridge.process_duplex_quantum(&raw_mic, ext.as_ref());
                if bridge.mic_shutter().is_closed() {
                    assert!(res.shutter_closed);
                    assert_eq!(
                        res.gated_mic_q15, SILENT_QUANTUM,
                        "HardwareMicShutter closed MUST zero every sample of gated_mic_q15"
                    );
                }
            }
            7 => {
                // Pop capture + AEC reference for a tab; verify zero mic leakage when shuttered.
                if !open_tabs.is_empty() {
                    let tid = open_tabs[usize::from(c.next_u8()) % open_tabs.len()];
                    if let Ok(aec) = bridge.pop_tab_capture_aec(tid) {
                        if bridge.mic_shutter().is_closed() {
                            assert_eq!(
                                aec.near_end_mic_q15, SILENT_QUANTUM,
                                "pop_tab_capture_aec must NEVER leak non-zero mic samples when shuttered"
                            );
                        }
                    }
                }
            }
            _ => {
                // Simulated SexBell crash & watchdog restart preserving hardware Collar lock state!
                let restart_state = if hw_locked {
                    ShutterState::Closed
                } else {
                    ShutterState::Open
                };
                bridge = WebRtcVoiceBridge::new(max_tabs, 4, restart_state);
                if hw_locked {
                    bridge.set_collar_hardware_lock(true);
                }
                open_tabs.clear();
                let _ = bridge.stats();
            }
        }
    }
}

/// Mode 2: `SexFiles` WebStorageVault eviction, AEAD tamper, & crypto-shred recovery chaos.
fn fuzz_sexfiles_storage_chaos(c: &mut ByteCursor<'_>) {
    let mut master_key = [0x5Au8; KEY_LEN];
    master_key[0] = c.next_u8();
    let global_cap = u64::from(c.next_u16() % 1024) + 256;
    let origin_cap = u64::from(c.next_u16() % 512) + 128;
    let mut vault = WebStorageVault::new(master_key, global_cap, origin_cap);

    let origins = [
        "https://alpha.sexos.org",
        "https://beta.sexos.org",
        "https://persist.sexos.org",
    ];
    let keys = ["k0", "k1", "k2", "k3"];
    let mut detached_records: Vec<(usize, EncryptedBlobRecord)> = Vec::new();

    // Mark origin 2 as PersistentStorage from the start to verify zero silent eviction.
    let _ = vault.grant_persistent_storage(origins[2]);
    let _ = vault.put(origins[2], StorageBucketKind::IndexedDb, "anchor", b"persist");

    let steps = usize::from(c.next_u8() % 30) + 6;
    for _ in 0..steps {
        let o_idx = usize::from(c.next_u8()) % origins.len();
        let origin = origins[o_idx];
        let bucket = match c.next_u8() % 4 {
            0 => StorageBucketKind::HttpCache,
            1 => StorageBucketKind::CacheStorage,
            2 => StorageBucketKind::IndexedDb,
            _ => StorageBucketKind::Opfs,
        };
        let key = keys[usize::from(c.next_u8()) % keys.len()];

        match c.next_u8() % 8 {
            0 => {
                let data = c.next_bytes(96);
                let _ = vault.put(origin, bucket, key, data);
                if let Some(rec) = vault.raw_record(origin, bucket, key).cloned() {
                    if detached_records.len() < 8 {
                        detached_records.push((o_idx, rec));
                    }
                }
            }
            1 => {
                let _ = vault.get(origin, bucket, key);
            }
            2 => {
                let _ = vault.delete(origin, bucket, key);
            }
            3 => {
                // Disk-pressure eviction must NEVER evict persistent origin's anchor.
                let target = u64::from(c.next_u16() % 512) + 1;
                let _ = vault.evict_under_pressure(target);
                if let Some(q) = vault.origin_quota(origins[2]) {
                    if q.persistent_storage {
                        assert_eq!(
                            vault.get(origins[2], StorageBucketKind::IndexedDb, "anchor"),
                            Ok(b"persist".to_vec()),
                            "PersistentStorage origin must NEVER be silently evicted"
                        );
                    }
                }
            }
            4 => {
                // Cryptographic clear_site_data on non-persistent origin -> old records unrecoverable.
                let clear_idx = usize::from(c.next_u8() % 2);
                let target_origin = origins[clear_idx];
                if vault.clear_site_data(target_origin).is_ok() {
                    for (rec_o, rec) in &detached_records {
                        if *rec_o == clear_idx {
                            let open_res = vault.open_raw_record(rec);
                            assert!(
                                matches!(
                                    open_res,
                                    Err(WebStorageError::KeyEpochMismatch { .. }
                                        | WebStorageError::AuthenticationFailed)
                                ),
                                "pre-clear detached record must be cryptographically unrecoverable"
                            );
                        }
                    }
                }
            }
            5 => {
                // AEAD tamper injection on live record -> get() must fail AuthenticationFailed.
                let tamper_origin = origins[usize::from(c.next_u8() % 2)];
                if let Some(rec) = vault.raw_record_mut(tamper_origin, bucket, key) {
                    rec.tag[0] ^= 0xFF;
                    assert_eq!(
                        vault.get(tamper_origin, bucket, key),
                        Err(WebStorageError::AuthenticationFailed),
                        "tampered AEAD tag must fail authentication"
                    );
                    // Delete corrupted record so vault stays clean.
                    let _ = vault.delete(tamper_origin, bucket, key);
                }
            }
            6 => {
                // Quota adjustment & stats check.
                let _ = vault.set_origin_quota(origins[0], u64::from(c.next_u16() % 512) + 64);
                let st = vault.stats();
                assert!(st.total_used_bytes <= st.global_capacity_bytes);
            }
            _ => {
                // Simulated SexFiles crash & clean remount.
                vault = WebStorageVault::new(master_key, global_cap, origin_cap);
                let _ = vault.grant_persistent_storage(origins[2]);
                let _ = vault.put(origins[2], StorageBucketKind::IndexedDb, "anchor", b"persist");
                detached_records.clear();
            }
        }
    }
}

/// Mode 3: `SexNet` Kaleidoscope transport SSRF, flow-control, CoDel, & restart chaos.
fn fuzz_sexnet_ssrf_chaos(c: &mut ByteCursor<'_>) {
    let mut bridge = KaleidoscopeNetBridge::new(3, 1024);
    let mut active_streams: Vec<u64> = Vec::new();
    let mut now_ms: u64 = 1_000;
    let mut now_us: u64 = 1_000_000;

    let hosts = [
        "public.sexos.org",
        "cdn.sexos.org",
        "internal.local",
        "metadata.internal",
    ];

    let steps = usize::from(c.next_u8() % 32) + 6;
    for _ in 0..steps {
        let host = hosts[usize::from(c.next_u8()) % hosts.len()];
        let ip = match c.next_u8() % 9 {
            0 => IpAddr::v4(93, 184, 216, 34),   // public
            1 => IpAddr::v4(127, 0, 0, 1),       // loopback
            2 => IpAddr::v4(10, 0, 0, 1),        // RFC 1918
            3 => IpAddr::v4(192, 168, 1, 10),    // RFC 1918
            4 => IpAddr::v4(169, 254, 169, 254), // AWS/GCP/Azure metadata
            5 => IpAddr::v4(100, 64, 0, 1),      // CGNAT
            6 => IpAddr::v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 127, 0, 0, 1]), // ::ffff:127.0.0.1
            7 => IpAddr::v6([0xFD, 0x00, 0x0E, 0xC2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0x54]), // fd00:ec2::254
            _ => IpAddr::v4(1, 1, 1, 1),         // public
        };

        match c.next_u8() % 9 {
            0 => {
                // Populate DNS positive or negative entry.
                let proto = if c.next_bool() {
                    DnsProtocol::DoH
                } else {
                    DnsProtocol::DoQ
                };
                if c.next_bool() {
                    let ttl = u64::from(c.next_u16()).max(100);
                    bridge.cache_dns_positive(host, alloc::vec![ip], proto, ttl, now_ms);
                } else {
                    bridge.cache_dns_negative(host, proto, Some(5_000), now_ms);
                }
            }
            1 => {
                // Open stream & enforce strict SSRF / cloud-metadata invariants.
                let trust = if c.next_bool() {
                    OriginTrust::UntrustedWeb
                } else {
                    OriginTrust::CollarAllowlisted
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
                // Force cloud-metadata check on metadata.internal.
                if host == "metadata.internal" {
                    bridge.cache_dns_positive(
                        host,
                        alloc::vec![IpAddr::v4(169, 254, 169, 254)],
                        DnsProtocol::DoH,
                        60_000,
                        now_ms,
                    );
                    let res = bridge.open_stream(OriginKey::https(host), trust, qos, alpn, now_ms);
                    assert!(
                        matches!(res, Err(TransportError::SsrfMetadataBlocked(_))),
                        "cloud metadata IP 169.254.169.254 must ALWAYS be blocked"
                    );
                } else {
                    let res = bridge.open_stream(OriginKey::https(host), trust, qos, alpn, now_ms);
                    if let Ok(sid) = res {
                        active_streams.push(sid);
                    }
                }
            }
            2 => {
                // Send data on an active stream (exercises flow-control backpressure).
                if !active_streams.is_empty() {
                    let sid = active_streams[usize::from(c.next_u8()) % active_streams.len()];
                    let payload = c.next_bytes(128);
                    let _ = bridge.send_on_stream(sid, payload, now_us);
                }
            }
            3 => {
                // Grant send window (including 0 and overflow checks).
                if !active_streams.is_empty() {
                    let sid = active_streams[usize::from(c.next_u8()) % active_streams.len()];
                    let inc = match c.next_u8() % 4 {
                        0 => 0,
                        1 => u32::MAX,
                        _ => u32::from(c.next_u16()),
                    };
                    let res = bridge.grant_send_window(sid, inc);
                    if inc == 0 {
                        assert_eq!(res, Err(TransportError::InvalidWindowUpdate));
                    }
                }
            }
            4 => {
                // Dequeue egress frames with advancing time (exercises DRR + CoDel).
                now_us = now_us.saturating_add(u64::from(c.next_u16()) * 4);
                let _ = bridge.poll_next_egress_frame(now_us);
            }
            5 => {
                // Inbound delivery & read.
                if !active_streams.is_empty() {
                    let sid = active_streams[usize::from(c.next_u8()) % active_streams.len()];
                    let chunk = c.next_bytes(64);
                    let _ = bridge.deliver_inbound(sid, chunk);
                    let _ = bridge.read_stream(sid, usize::from(c.next_u8()));
                }
            }
            6 => {
                // Graceful close or abrupt RST_STREAM.
                if !active_streams.is_empty() {
                    let idx = usize::from(c.next_u8()) % active_streams.len();
                    let sid = active_streams.swap_remove(idx);
                    if c.next_bool() {
                        let _ = bridge.close_stream(sid, now_ms);
                    } else {
                        let _ = bridge.reset_stream(sid, u32::from(c.next_u8()), now_ms);
                    }
                }
            }
            7 => {
                // Advance time & evict idle connections / expired DNS.
                now_ms = now_ms.saturating_add(u64::from(c.next_u16()));
                let _ = bridge.evict_idle_connections(now_ms);
                let _ = bridge.dns_cache.purge_expired(now_ms);
            }
            _ => {
                // Simulated SexNet daemon crash & clean restart!
                bridge = KaleidoscopeNetBridge::new(3, 1024);
                active_streams.clear();
                let _ = bridge.stats();
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let mut cursor = ByteCursor::new(&data[1..]);

    match mode % 5 {
        0 => fuzz_sexdisplay_chaos(&mut cursor),
        1 => fuzz_sexbell_shutter_chaos(&mut cursor),
        2 => fuzz_sexfiles_storage_chaos(&mut cursor),
        3 => fuzz_sexnet_ssrf_chaos(&mut cursor),
        _ => {
            fuzz_sexdisplay_chaos(&mut cursor);
            fuzz_sexbell_shutter_chaos(&mut cursor);
            fuzz_sexfiles_storage_chaos(&mut cursor);
            fuzz_sexnet_ssrf_chaos(&mut cursor);
        }
    }
});
