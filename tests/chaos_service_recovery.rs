// SPDX-License-Identifier: GPL-3.0-only
//! Wave 37 Lane 3 (W37-L3): SexOS Microkernel Fault-Injection & Chaos Recovery Proof Suite.
//!
//! Standalone chaos verification harness (`rustc --edition=2021 --test -D warnings`)
//! directly importing the live production SexOS server and Collar modules via
//! `#[path = "../..."]`:
//! - `servers/sexfiles/src/web_storage_store.rs`
//! - `servers/sexdisplay/src/webgpu_surface_bridge.rs`
//! - `servers/sexbell/src/webrtc_voice_bridge.rs`
//! - `servers/sexnet/src/kaleidoscope_transport.rs`
//! - `crates/sex-web/src/collar_web_permissions.rs`
//!
//! Simulates sudden mid-workload microkernel server crashes, forced restarts,
//! hardware privacy shutter persistence, AEAD tamper/shred faults, SSRF wall
//! preservation, 100-tab capability revocation storms, and cascading multi-server
//! supervisor restart-budget exhaustion with safe A/B `hotswap` fallback.

#![forbid(unsafe_code)]

#[allow(dead_code)]
#[path = "../servers/sexfiles/src/web_storage_store.rs"]
mod web_storage_store;

#[allow(dead_code)]
#[path = "../servers/sexdisplay/src/webgpu_surface_bridge.rs"]
mod webgpu_surface_bridge;

#[allow(dead_code)]
#[path = "../servers/sexbell/src/webrtc_voice_bridge.rs"]
mod webrtc_voice_bridge;

#[allow(dead_code)]
#[path = "../servers/sexnet/src/kaleidoscope_transport.rs"]
mod kaleidoscope_transport;

#[allow(dead_code)]
#[path = "../crates/sex-web/src/collar_web_permissions.rs"]
mod collar_web_permissions;

#[cfg(test)]
mod chaos_recovery_tests {
    use std::collections::{BTreeMap, VecDeque};

    use crate::collar_web_permissions::{
        CollarWebPermissionsBroker, DenyReason, GrantScope, MediaStreamKind, PermissionDecision,
        StreamStartError, StreamState as CollarStreamState, TabVisibility, TokenError,
        WebPermission,
    };
    use crate::kaleidoscope_transport::{
        AlpnProtocol, CollarEgressPolicy, DnsProtocol, IpAddr, KaleidoscopeNetBridge, OriginKey,
        OriginTrust, TransportError, TransportQoSClass, CODEL_INTERVAL_US,
    };
    use crate::web_storage_store::{
        EncryptedBlobRecord, StorageBucketKind, WebStorageError, WebStorageVault, KEY_LEN,
    };
    use crate::webgpu_surface_bridge::{
        BufferBacking, DamageRect, Hdr10Metadata, SlotState, SurfaceFormat, SurfaceProducerKind,
        SurfaceSwapchainRegistry, SwapchainError, SwapchainSurfaceConfig, SyncFence, VrrTargetRate,
        MAX_SURFACES_PER_CLIENT, TRIPLE_BUFFER_SLOTS,
    };
    use crate::webrtc_voice_bridge::{
        Q15Quantum, ShutterState, VoiceBridgeError, WebRtcVoiceBridge, Q15_ONE, SILENT_QUANTUM,
        SOFT_CLIP_KNEE_Q15, WEBRTC_QUANTUM_SAMPLES,
    };

    // =========================================================================
    // SexOS Microkernel Service Supervisor & A/B Hotswap Model
    // =========================================================================

    const MAX_RESTARTS_PER_WINDOW: usize = 4;
    const RESTART_WINDOW_MS: u64 = 60_000;
    const BASE_BACKOFF_MS: u64 = 100;
    const MAX_BACKOFF_MS: u64 = 3_200;

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum ServiceId {
        CollarBroker,
        SexFiles,
        SexNet,
        SexBell,
        SexDisplay,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum HotswapSlot {
        SlotA,
        SlotB,
    }

    impl HotswapSlot {
        const fn alternate(self) -> Self {
            match self {
                Self::SlotA => Self::SlotB,
                Self::SlotB => Self::SlotA,
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum SupervisorAction {
        RestartWithBackoff {
            attempt: usize,
            backoff_ms: u64,
            active_slot: HotswapSlot,
        },
        TriggerAbHotswapFallback {
            from_slot: HotswapSlot,
            to_slot: HotswapSlot,
            crashes_in_window: usize,
        },
        QuarantinedSafeMode {
            active_slot: HotswapSlot,
        },
    }

    #[derive(Clone, Debug)]
    struct SupervisedService {
        active_slot: HotswapSlot,
        fallback_used: bool,
        quarantined: bool,
        consecutive_failures: usize,
        crash_timestamps_ms: VecDeque<u64>,
        total_restarts: u64,
        total_hotswaps: u64,
    }

    impl SupervisedService {
        fn new() -> Self {
            Self {
                active_slot: HotswapSlot::SlotA,
                fallback_used: false,
                quarantined: false,
                consecutive_failures: 0,
                crash_timestamps_ms: VecDeque::new(),
                total_restarts: 0,
                total_hotswaps: 0,
            }
        }

        fn prune_window(&mut self, now_ms: u64) {
            while let Some(&ts) = self.crash_timestamps_ms.front() {
                if now_ms.saturating_sub(ts) > RESTART_WINDOW_MS {
                    self.crash_timestamps_ms.pop_front();
                } else {
                    break;
                }
            }
        }

        fn record_healthy_heartbeat(&mut self, now_ms: u64) {
            self.prune_window(now_ms);
            if self.crash_timestamps_ms.is_empty() {
                self.consecutive_failures = 0;
            }
        }

        fn on_crash(&mut self, now_ms: u64) -> SupervisorAction {
            if self.quarantined {
                return SupervisorAction::QuarantinedSafeMode {
                    active_slot: self.active_slot,
                };
            }

            self.prune_window(now_ms);
            self.crash_timestamps_ms.push_back(now_ms);
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);

            if self.crash_timestamps_ms.len() > MAX_RESTARTS_PER_WINDOW {
                if !self.fallback_used {
                    let from_slot = self.active_slot;
                    let to_slot = from_slot.alternate();
                    let crashes_in_window = self.crash_timestamps_ms.len();
                    self.active_slot = to_slot;
                    self.fallback_used = true;
                    self.crash_timestamps_ms.clear();
                    self.consecutive_failures = 0;
                    self.total_hotswaps = self.total_hotswaps.saturating_add(1);
                    return SupervisorAction::TriggerAbHotswapFallback {
                        from_slot,
                        to_slot,
                        crashes_in_window,
                    };
                }
                self.quarantined = true;
                return SupervisorAction::QuarantinedSafeMode {
                    active_slot: self.active_slot,
                };
            }

            let shift = (self.consecutive_failures.saturating_sub(1)).min(10) as u32;
            let backoff_ms = BASE_BACKOFF_MS
                .saturating_mul(1u64 << shift)
                .min(MAX_BACKOFF_MS);
            self.total_restarts = self.total_restarts.saturating_add(1);

            SupervisorAction::RestartWithBackoff {
                attempt: self.consecutive_failures,
                backoff_ms,
                active_slot: self.active_slot,
            }
        }
    }

    struct MicrokernelSupervisor {
        services: BTreeMap<ServiceId, SupervisedService>,
    }

    impl MicrokernelSupervisor {
        fn new() -> Self {
            let mut services = BTreeMap::new();
            for id in [
                ServiceId::CollarBroker,
                ServiceId::SexFiles,
                ServiceId::SexNet,
                ServiceId::SexBell,
                ServiceId::SexDisplay,
            ] {
                services.insert(id, SupervisedService::new());
            }
            Self { services }
        }

        fn on_service_crash(&mut self, id: ServiceId, now_ms: u64) -> SupervisorAction {
            self.services
                .get_mut(&id)
                .expect("registered microkernel service")
                .on_crash(now_ms)
        }

        fn record_healthy(&mut self, id: ServiceId, now_ms: u64) {
            if let Some(svc) = self.services.get_mut(&id) {
                svc.record_healthy_heartbeat(now_ms);
            }
        }

        fn service(&self, id: ServiceId) -> &SupervisedService {
            self.services.get(&id).expect("registered microkernel service")
        }
    }

    /// Persistent hardware latch owned by the SexOS kernel / Collar chip,
    /// surviving userspace `SexBell` crashes and restarts.
    #[derive(Clone, Copy, Debug)]
    struct KernelCollarShutterLatch {
        mic_hardware_locked: bool,
        mic_state: ShutterState,
    }

    impl KernelCollarShutterLatch {
        fn new_open() -> Self {
            Self {
                mic_hardware_locked: false,
                mic_state: ShutterState::Open,
            }
        }

        fn engage_hardware_lock(&mut self) {
            self.mic_hardware_locked = true;
            self.mic_state = ShutterState::Closed;
        }

        fn release_hardware_lock(&mut self) {
            self.mic_hardware_locked = false;
        }

        fn hydrate_voice_bridge(&self, max_tabs: usize, ring_quanta: usize) -> WebRtcVoiceBridge {
            let initial = if self.mic_hardware_locked {
                ShutterState::Closed
            } else {
                self.mic_state
            };
            let mut bridge = WebRtcVoiceBridge::new(max_tabs, ring_quanta, initial);
            if self.mic_hardware_locked {
                bridge.set_collar_hardware_lock(true);
            }
            bridge
        }
    }

    // =========================================================================
    // Test Helpers
    // =========================================================================

    fn make_dmabuf_backings(size_bytes: u64, base_fd: u64) -> [BufferBacking; TRIPLE_BUFFER_SLOTS] {
        [
            BufferBacking::DmaBuf {
                fd_id: base_fd,
                modifier: 0x0100_0000_0000_0001,
                offset_bytes: 0,
                size_bytes,
            },
            BufferBacking::DmaBuf {
                fd_id: base_fd + 1,
                modifier: 0x0100_0000_0000_0001,
                offset_bytes: 0,
                size_bytes,
            },
            BufferBacking::DmaBuf {
                fd_id: base_fd + 2,
                modifier: 0x0100_0000_0000_0001,
                offset_bytes: 0,
                size_bytes,
            },
        ]
    }

    fn make_webgpu_config(
        client_id: u32,
        width: u32,
        height: u32,
        format: SurfaceFormat,
        vrr_target: VrrTargetRate,
        hdr10: Option<Hdr10Metadata>,
    ) -> SwapchainSurfaceConfig {
        let stride = format.min_aligned_stride_bytes(width).unwrap();
        SwapchainSurfaceConfig {
            client_id,
            producer: SurfaceProducerKind::WebGpu,
            width,
            height,
            stride_bytes: stride,
            format,
            vrr_target,
            hdr10,
        }
    }

    fn test_master_key(seed: u8) -> [u8; KEY_LEN] {
        let mut key = [0u8; KEY_LEN];
        for (i, b) in key.iter_mut().enumerate() {
            *b = seed.wrapping_add((i as u8).wrapping_mul(17));
        }
        key
    }

    fn tone_quantum(amplitude: i16) -> Q15Quantum {
        let mut q = SILENT_QUANTUM;
        for (i, sample) in q.iter_mut().enumerate() {
            *sample = if i % 2 == 0 { amplitude } else { -amplitude };
        }
        q
    }

    // =========================================================================
    // 1. SexDisplay Crash & WebGPU Swapchain Reattach
    // =========================================================================

    #[test]
    fn chaos_sexdisplay_crash_and_swapchain_reattach() {
        let mut compositor = SurfaceSwapchainRegistry::new();

        let configs = [
            make_webgpu_config(
                101,
                1920,
                1080,
                SurfaceFormat::Bgra8UnormSrgb,
                VrrTargetRate::Hz120,
                None,
            ),
            make_webgpu_config(
                102,
                2560,
                1440,
                SurfaceFormat::Rgba16Float,
                VrrTargetRate::Hz240,
                Some(Hdr10Metadata::new(1000, 400, true)),
            ),
            make_webgpu_config(
                103,
                1280,
                720,
                SurfaceFormat::Bgra8UnormSrgb,
                VrrTargetRate::Hz60,
                None,
            ),
        ];

        let mut pre_crash_ids = Vec::new();
        for (idx, cfg) in configs.iter().enumerate() {
            let req = cfg
                .format
                .required_buffer_bytes(cfg.height, cfg.stride_bytes)
                .unwrap();
            let sid = compositor
                .create_surface(*cfg, make_dmabuf_backings(req, 1_000 + (idx as u64) * 10))
                .unwrap();
            pre_crash_ids.push(sid);
        }
        assert_eq!(compositor.total_surfaces(), 3);

        // Drive all 3 WebGPU surfaces into mid-frame in-flight state:
        // slot 0 latched on FrontScanout, slot 1 queued Presented, slot 2 Acquired mid-render.
        for (i, &sid) in pre_crash_ids.iter().enumerate() {
            let s0 = compositor.acquire_back_buffer(sid).unwrap();
            let s1 = compositor.acquire_back_buffer(sid).unwrap();
            let s2 = compositor.acquire_back_buffer(sid).unwrap();
            assert_eq!([s0, s1, s2], [0, 1, 2]);

            let r0 = compositor
                .present_with_fence(
                    sid,
                    s0,
                    SyncFence::new(10 + i as u64, 100_000),
                    &[DamageRect::new(0, 0, 640, 360)],
                    None,
                )
                .unwrap();
            assert!(r0.latched_as_front);

            let r1 = compositor
                .present_with_fence(
                    sid,
                    s1,
                    SyncFence::new(11 + i as u64, 108_333),
                    &[DamageRect::new(100, 100, 320, 240)],
                    None,
                )
                .unwrap();
            assert!(!r1.latched_as_front);

            // Surface has 0 free slots and 2 frames in-flight + 1 slot actively rendering.
            assert_eq!(
                compositor.acquire_back_buffer(sid),
                Err(SwapchainError::NoFreeBufferSlot)
            );
            assert_eq!(compositor.get(sid).unwrap().slots()[s2].state, SlotState::Acquired);
        }

        // --- CHAOS FAULT: Sudden SexDisplay compositor crash mid-frame! ---
        drop(compositor);

        // --- RECOVERY: Fresh SexDisplay compositor instance comes up ---
        let mut recovered = SurfaceSwapchainRegistry::new();
        assert_eq!(recovered.total_surfaces(), 0);

        // Old surface IDs are gone (fail-closed UnknownSurface).
        for &old_sid in &pre_crash_ids {
            assert_eq!(
                recovered.acquire_back_buffer(old_sid),
                Err(SwapchainError::UnknownSurface(old_sid))
            );
        }

        // Re-register all 3 WebGPU surfaces with fresh swapchains.
        let mut post_crash_ids = Vec::new();
        for (idx, cfg) in configs.iter().enumerate() {
            let req = cfg
                .format
                .required_buffer_bytes(cfg.height, cfg.stride_bytes)
                .unwrap();
            let sid = recovered
                .create_surface(*cfg, make_dmabuf_backings(req, 5_000 + (idx as u64) * 10))
                .unwrap();
            post_crash_ids.push(sid);

            // Verify zero stale-slot corruption and clean fence reset.
            let surf = recovered.get(sid).unwrap();
            assert_eq!(surf.front_slot_index(), None);
            assert_eq!(surf.queued_present_count(), 0);
            assert_eq!(surf.last_presented_fence(), None);
            for slot in surf.slots() {
                assert_eq!(slot.state, SlotState::Free);
                assert_eq!(slot.last_fence, None);
                assert_eq!(slot.acquire_count, 0);
                assert_eq!(slot.present_count, 0);
            }
        }
        assert_eq!(recovered.total_surfaces(), 3);

        // Verify fence reset starts cleanly from seq=1, still enforces monotonicity,
        // and completes acquire -> present -> retire cycles cleanly on all 3 surfaces.
        for &sid in &post_crash_ids {
            let s0 = recovered.acquire_back_buffer(sid).unwrap();
            assert_eq!(s0, 0);
            // Zero fence sequence still rejected.
            assert_eq!(
                recovered.present_with_fence(sid, s0, SyncFence::new(0, 1_000), &[], None),
                Err(SwapchainError::InvalidFenceSequence)
            );
            // Fresh fence seq=1 succeeds (previously pre-crash was seq=11..13).
            let receipt = recovered
                .present_with_fence(sid, s0, SyncFence::new(1, 200_000), &[], None)
                .unwrap();
            assert!(receipt.latched_as_front);

            // Monotonicity enforced on post-recovery fence stream.
            let s1 = recovered.acquire_back_buffer(sid).unwrap();
            assert_eq!(
                recovered.present_with_fence(sid, s1, SyncFence::new(1, 204_167), &[], None),
                Err(SwapchainError::NonMonotonicFence {
                    attempted: 1,
                    last_accepted: 1
                })
            );
            let r1 = recovered
                .present_with_fence(sid, s1, SyncFence::new(2, 204_167), &[], None)
                .unwrap();
            assert!(!r1.latched_as_front);

            let retired = recovered.retire_front_buffer(sid).unwrap();
            assert_eq!(retired.retired_slot_index, 0);
            assert_eq!(retired.promoted_front_slot, Some(1));
        }
    }

    // =========================================================================
    // 2. SexBell Crash Preserves Hardware Collar Mic Shutter (Fail-Closed 0)
    // =========================================================================

    #[test]
    fn chaos_sexbell_crash_preserves_collar_mic_shutter() {
        let mut kernel_latch = KernelCollarShutterLatch::new_open();
        let mut sexbell = kernel_latch.hydrate_voice_bridge(8, 8);
        sexbell.open_tab(42).unwrap();
        sexbell.open_tab(43).unwrap();

        // Normal audio flows while shutter is open.
        let hot_mic = tone_quantum(14_000);
        let far_end = tone_quantum(6_000);
        sexbell.push_tab_render(42, &far_end).unwrap();
        let pre_lock = sexbell.process_duplex_quantum(&hot_mic, None);
        assert!(!pre_lock.shutter_closed);
        assert_eq!(pre_lock.gated_mic_q15, hot_mic);

        // Engage Hardware Collar Mic Shutter.
        kernel_latch.engage_hardware_lock();
        sexbell.set_collar_hardware_lock(true);
        assert!(sexbell.mic_shutter().is_closed());
        assert!(sexbell.mic_shutter().is_collar_locked());
        assert_eq!(
            sexbell.set_shutter_state(ShutterState::Open),
            Err(VoiceBridgeError::HardwareShutterLocked)
        );

        // Verify queued pre-shutter capture was purged and new tick is exact 0 silence.
        let locked_tick = sexbell.process_duplex_quantum(&hot_mic, None);
        assert!(locked_tick.shutter_closed);
        assert_eq!(locked_tick.gated_mic_q15, SILENT_QUANTUM);

        // --- CHAOS FAULT: Sudden SexBell audio server crash while shutter is engaged! ---
        drop(sexbell);

        // --- RECOVERY: SexBell restarts and hydrates from Kernel Collar hardware latch ---
        let mut restarted = kernel_latch.hydrate_voice_bridge(8, 8);
        assert!(restarted.mic_shutter().is_closed());
        assert!(restarted.mic_shutter().is_collar_locked());

        // Re-attach WebRTC tabs after restart.
        restarted.open_tab(42).unwrap();
        restarted.open_tab(43).unwrap();

        // Malicious or buggy software attempt to reopen mic after restart MUST fail closed.
        assert_eq!(
            restarted.set_shutter_state(ShutterState::Open),
            Err(VoiceBridgeError::HardwareShutterLocked)
        );

        // Process 16 consecutive 2.67 ms duplex quanta with loud live mic input.
        for _ in 0..16 {
            let _ = restarted.push_tab_render(42, &far_end).unwrap();
            let res = restarted.process_duplex_quantum(&hot_mic, None);
            assert!(res.shutter_closed);
            assert_eq!(res.gated_mic_q15, SILENT_QUANTUM);

            let aec_42 = restarted.pop_tab_capture_aec(42).unwrap();
            let aec_43 = restarted.pop_tab_capture_aec(43).unwrap();
            assert!(aec_42.shutter_closed);
            assert!(aec_43.shutter_closed);
            assert_eq!(aec_42.near_end_mic_q15, SILENT_QUANTUM);
            assert_eq!(aec_43.near_end_mic_q15, SILENT_QUANTUM);
        }
        assert_eq!(restarted.stats().shutter_zeroed_quanta, 16);

        // Only after explicit physical Collar unlock + open does capture resume.
        kernel_latch.release_hardware_lock();
        restarted.set_collar_hardware_lock(false);
        restarted.set_shutter_state(ShutterState::Open).unwrap();
        let resumed = restarted.process_duplex_quantum(&hot_mic, None);
        assert!(!resumed.shutter_closed);
        assert_eq!(resumed.gated_mic_q15, hot_mic);
    }

    // =========================================================================
    // 3. SexFiles Crash Mid-Write Preserves AEAD & Cryptographic Shred
    // =========================================================================

    #[test]
    fn chaos_sexfiles_crash_mid_write_preserves_aead_and_shred() {
        let master_key = test_master_key(0x5A);
        let mut vault = WebStorageVault::new(master_key, 4 * 1024 * 1024, 1024 * 1024);

        let bank = "https://bank.example";
        let chat = "https://chat.example";
        let ephemeral = "https://ephemeral.example";

        let bank_secret = b"ledger-balance:987654321;nonce=abc123";
        let chat_history = b"e2ee-message-ring-v1:hello-kaleidoscope";
        let ephemeral_token = b"one-time-ephemeral-session-secret-xyz";

        vault
            .put(bank, StorageBucketKind::IndexedDb, "acct/primary", bank_secret)
            .unwrap();
        vault
            .put(chat, StorageBucketKind::Opfs, "threads/001.bin", chat_history)
            .unwrap();
        vault
            .put(
                ephemeral,
                StorageBucketKind::CacheStorage,
                "session/auth",
                ephemeral_token,
            )
            .unwrap();

        // Snapshot committed encrypted blob from ephemeral origin prior to shred.
        let pre_shred_ephemeral_blob: EncryptedBlobRecord = vault
            .raw_record(ephemeral, StorageBucketKind::CacheStorage, "session/auth")
            .unwrap()
            .clone();
        // Ciphertext must never leak plaintext.
        assert_ne!(pre_shred_ephemeral_blob.ciphertext.as_slice(), ephemeral_token);

        // --- CHAOS FAULT A: Mid-write torn/tampered ciphertext on chat/corrupt ---
        vault
            .put(chat, StorageBucketKind::Opfs, "threads/torn.bin", b"in-flight-write-payload")
            .unwrap();
        {
            let torn = vault
                .raw_record_mut(chat, StorageBucketKind::Opfs, "threads/torn.bin")
                .unwrap();
            // Simulate partial sector flip / crash corruption in ciphertext.
            torn.ciphertext[4] ^= 0xFF;
        }

        // Committed untampered blobs decrypt cleanly.
        assert_eq!(
            vault.get(bank, StorageBucketKind::IndexedDb, "acct/primary").unwrap(),
            bank_secret
        );
        assert_eq!(
            vault.get(chat, StorageBucketKind::Opfs, "threads/001.bin").unwrap(),
            chat_history
        );

        // Tampered mid-write blob MUST fail closed with AuthenticationFailed.
        assert_eq!(
            vault.get(chat, StorageBucketKind::Opfs, "threads/torn.bin"),
            Err(WebStorageError::AuthenticationFailed)
        );
        assert!(vault.stats().total_auth_failures >= 1);

        // --- CHAOS FAULT B: clear_site_data cryptographic shred + crash replay attempt ---
        let clear_report = vault.clear_site_data(ephemeral).unwrap();
        assert_eq!(clear_report.purged_records, 1);
        assert_eq!(clear_report.previous_key_epoch, 1);
        assert_eq!(clear_report.new_key_epoch, 2);

        // Normal lookup is gone.
        assert_eq!(
            vault.get(ephemeral, StorageBucketKind::CacheStorage, "session/auth"),
            Err(WebStorageError::NotFound)
        );

        // Even if an attacker or crash-recovery journal replays the raw pre-shred
        // encrypted blob from disk, open_raw_record MUST fail closed on epoch mismatch!
        assert_eq!(
            vault.open_raw_record(&pre_shred_ephemeral_blob),
            Err(WebStorageError::KeyEpochMismatch {
                record_epoch: 1,
                current_epoch: 2
            })
        );

        // Even if the attacker forges key_epoch=2 on the old ciphertext, HMAC-SHA256-128
        // tag verification MUST fail closed because the derived per-epoch key changed!
        let mut forged_epoch_blob = pre_shred_ephemeral_blob;
        forged_epoch_blob.key_epoch = 2;
        assert_eq!(
            vault.open_raw_record(&forged_epoch_blob),
            Err(WebStorageError::AuthenticationFailed)
        );

        // Sibling origins remain completely intact and decryptable.
        assert_eq!(
            vault.get(bank, StorageBucketKind::IndexedDb, "acct/primary").unwrap(),
            bank_secret
        );
        assert_eq!(
            vault.get(chat, StorageBucketKind::Opfs, "threads/001.bin").unwrap(),
            chat_history
        );
    }

    // =========================================================================
    // 4. SexNet Crash Drains Pools & Preserves SSRF Private-IP Wall
    // =========================================================================

    #[test]
    fn chaos_sexnet_crash_drains_pools_and_preserves_ssrf_wall() {
        let mut policy = CollarEgressPolicy::new();
        policy.allow_host("intranet.collar.local");

        let mut net = KaleidoscopeNetBridge::default();
        net.egress_policy = policy.clone();

        let pub_ip = IpAddr::v4(93, 184, 216, 34);
        let cdn_ip = IpAddr::v4(151, 101, 1, 69);

        net.cache_dns_positive("app.example", vec![pub_ip], DnsProtocol::DoQ, 60_000, 1_000);
        net.cache_dns_positive("cdn.example", vec![cdn_ip], DnsProtocol::DoH, 60_000, 1_000);

        // Open active H3 and H2 streams across both origins.
        let s_h3_1 = net
            .open_stream(
                OriginKey::https("app.example"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http3,
                1_000,
            )
            .unwrap();
        let s_h3_2 = net
            .open_stream(
                OriginKey::https("app.example"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Subresource,
                AlpnProtocol::Http3,
                1_005,
            )
            .unwrap();
        let s_h2_1 = net
            .open_stream(
                OriginKey::https("cdn.example"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::Media4K60,
                AlpnProtocol::Http2,
                1_010,
            )
            .unwrap();

        net.send_on_stream(s_h3_1, b"GET / HTTP/3", 1_000_000).unwrap();
        net.send_on_stream(s_h3_2, b"GET /app.js HTTP/3", 1_005_000)
            .unwrap();
        net.send_on_stream(s_h2_1, b"GET /chunk.m4s HTTP/2", 1_010_000)
            .unwrap();
        assert_eq!(net.streams.len(), 3);
        assert_eq!(net.scheduler.pending_count(), 3);

        // --- CHAOS FAULT: Sudden SexNet crash under active H2/H3 streams ---
        // Teardown all in-flight streams with INTERNAL_ERROR (0x2) and drop server.
        let active_ids: Vec<u64> = net.streams.keys().copied().collect();
        for sid in active_ids {
            net.reset_stream(sid, 0x2, 2_000).unwrap();
        }
        assert!(net.streams.is_empty());
        assert_eq!(net.stats().streams_reset, 3);
        drop(net);

        // --- RECOVERY: Fresh SexNet bridge starts with preserved CollarEgressPolicy ---
        let mut recovered = KaleidoscopeNetBridge::default();
        recovered.egress_policy = policy;
        assert!(recovered.streams.is_empty());
        assert!(recovered.origin_pools.is_empty());

        // Populate DNS for SSRF attack targets + legitimate public origin.
        let ssrf_targets: [(&str, IpAddr, bool); 8] = [
            ("loopback.evil", IpAddr::v4(127, 0, 0, 1), false),
            (
                "ipv6-loopback.evil",
                IpAddr::v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
                false,
            ),
            ("rfc1918-a.evil", IpAddr::v4(10, 0, 0, 5), false),
            ("rfc1918-b.evil", IpAddr::v4(172, 16, 4, 2), false),
            ("rfc1918-c.evil", IpAddr::v4(192, 168, 1, 1), false),
            ("imds-v4.evil", IpAddr::v4(169, 254, 169, 254), true),
            (
                "imds-v6.evil",
                IpAddr::v6([0xFD, 0x00, 0x0E, 0xC2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0x54]),
                true,
            ),
            (
                "v4mapped-loopback.evil",
                IpAddr::v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, 127, 0, 0, 1]),
                false,
            ),
        ];

        for (host, ip, is_metadata) in ssrf_targets {
            recovered.cache_dns_positive(host, vec![ip], DnsProtocol::DoH, 30_000, 3_000);
            let res = recovered.open_stream(
                OriginKey::https(host),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http3,
                3_000,
            );
            if is_metadata {
                assert_eq!(res, Err(TransportError::SsrfMetadataBlocked(ip)));
            } else {
                assert_eq!(res, Err(TransportError::SsrfPrivateIpBlocked(ip)));
            }
        }
        assert_eq!(recovered.stats().ssrf_blocked, 8);
        assert!(recovered.streams.is_empty());

        // Public origin pool recovers cleanly post-restart.
        recovered.cache_dns_positive("app.example", vec![pub_ip], DnsProtocol::DoQ, 60_000, 3_100);
        let new_s1 = recovered
            .open_stream(
                OriginKey::https("app.example"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http3,
                3_100,
            )
            .unwrap();
        let sent = recovered
            .send_on_stream(new_s1, b"GET /recovered HTTP/3", 3_100_000)
            .unwrap();
        assert_eq!(sent, 21);
        let frame = recovered.poll_next_egress_frame(3_100_500).unwrap();
        assert_eq!(frame.stream_id, new_s1);
        recovered.close_stream(new_s1, 3_200).unwrap();
        assert!(recovered.streams.is_empty());
    }

    // =========================================================================
    // 5. Collar 100-Tab Token Revocation Storm & Audit Ring Chain Integrity
    // =========================================================================

    #[test]
    fn chaos_collar_token_revocation_storm() {
        // Use a 256-entry ring so the 100-tab storm forces heavy ring wraparound
        // while verifying SHA-256 hash-chain integrity across evictions.
        let mut broker = CollarWebPermissionsBroker::with_config(
            test_master_key(0xC3),
            300_000,
            256,
            4_096,
        );

        let mut minted_tokens = Vec::with_capacity(200);
        let mut active_stream_ids = Vec::with_capacity(200);
        let mut now_ms = 10_000u64;

        // Spawn 100 tabs with Camera & Microphone Collar grants, tokens, and live streams.
        for tab_id in 1..=100u64 {
            let origin = format!("https://meet-{tab_id}.example");
            broker
                .set_grant(
                    &origin,
                    WebPermission::Camera,
                    GrantScope::AllowSession,
                    Some(tab_id),
                    now_ms,
                )
                .unwrap();
            broker
                .set_grant(
                    &origin,
                    WebPermission::Microphone,
                    GrantScope::AllowSession,
                    Some(tab_id),
                    now_ms,
                )
                .unwrap();

            let cam_tok = match broker.request_permission(&origin, WebPermission::Camera, tab_id, now_ms) {
                PermissionDecision::Granted(t) => t,
                other => panic!("expected camera grant for tab {tab_id}, got {other:?}"),
            };
            let mic_tok = match broker.request_permission(&origin, WebPermission::Microphone, tab_id, now_ms) {
                PermissionDecision::Granted(t) => t,
                other => panic!("expected mic grant for tab {tab_id}, got {other:?}"),
            };

            let cam_sid = broker
                .start_media_stream(
                    &origin,
                    tab_id,
                    MediaStreamKind::Camera,
                    Some(&cam_tok),
                    false,
                    now_ms,
                )
                .unwrap();
            let mic_sid = broker
                .start_media_stream(
                    &origin,
                    tab_id,
                    MediaStreamKind::Microphone,
                    Some(&mic_tok),
                    false,
                    now_ms,
                )
                .unwrap();

            minted_tokens.push((tab_id, origin.clone(), WebPermission::Camera, cam_tok));
            minted_tokens.push((tab_id, origin, WebPermission::Microphone, mic_tok));
            active_stream_ids.push(cam_sid);
            active_stream_ids.push(mic_sid);
            now_ms += 5;
        }

        let pre_storm_led = broker.privacy_indicator_state();
        assert!(pre_storm_led.camera_active);
        assert!(pre_storm_led.mic_active);
        assert_eq!(pre_storm_led.active_origins.len(), 100);

        // --- CHAOS STORM: Rapid tab crashes + backgrounding + shutter toggles ---
        // Phase A: Tabs 1..=33 crash suddenly.
        for tab_id in 1..=33u64 {
            now_ms += 1;
            broker.on_tab_closed(tab_id, now_ms);
        }

        // Phase B: Tabs 34..=66 rapidly backgrounded.
        for tab_id in 34..=66u64 {
            now_ms += 1;
            let suspended =
                broker.on_tab_visibility_change(tab_id, TabVisibility::Background, now_ms);
            assert_eq!(suspended.len(), 2);
        }

        // Phase C: Rapid hardware privacy shutter toggle storm (engage -> release -> engage).
        now_ms += 10;
        let cut = broker.set_hardware_privacy_shutter(true, now_ms);
        // Remaining 67 tabs * 2 streams = 134 streams (both Active and SuspendedBackground) cut.
        assert_eq!(cut.len(), 134);
        now_ms += 10;
        broker.set_hardware_privacy_shutter(false, now_ms);
        now_ms += 10;
        broker.set_hardware_privacy_shutter(true, now_ms);

        // Phase D: Remaining tabs close.
        for tab_id in 34..=100u64 {
            now_ms += 1;
            broker.on_tab_closed(tab_id, now_ms);
        }
        now_ms += 10;
        broker.set_hardware_privacy_shutter(false, now_ms);

        // Verify ZERO leaked capabilities across all 200 minted tokens.
        now_ms += 10;
        for (tab_id, origin, perm, tok) in &minted_tokens {
            let res = broker.verify_token(tok, origin, *perm, *tab_id, now_ms);
            assert_eq!(
                res,
                Err(TokenError::Revoked),
                "leaked token for tab {tab_id} perm {perm:?}"
            );
        }

        // Verify all 200 media streams are stopped/revoked and privacy LED is dark.
        for sid in active_stream_ids {
            let state = broker.stream(sid).unwrap().state;
            assert!(matches!(
                state,
                CollarStreamState::Stopped | CollarStreamState::RevokedShutter
            ));
        }
        let post_storm_led = broker.privacy_indicator_state();
        assert!(!post_storm_led.camera_active);
        assert!(!post_storm_led.mic_active);
        assert!(!post_storm_led.screen_share_active);
        assert!(post_storm_led.active_origins.is_empty());

        // Verify SHA-256 hash-chained audit ring remained 100% unbroken across wraparound!
        assert_eq!(broker.audit_ring().len(), 256);
        assert_eq!(broker.audit_ring().verify_chain(), Ok(()));
    }

    // =========================================================================
    // 6. Cascading Multi-Server Restart Budget & A/B Hotswap Fallback
    // =========================================================================

    #[test]
    fn chaos_cascading_multi_server_restart_budget() {
        let mut supervisor = MicrokernelSupervisor::new();

        // 1. Transient crashes on SexBell and SexNet stay within restart budget with
        //    strict exponential backoff (100 -> 200 -> 400 -> 800 ms).
        let expected_backoffs = [100u64, 200, 400, 800];
        for (idx, &expected_ms) in expected_backoffs.iter().enumerate() {
            let action = supervisor.on_service_crash(ServiceId::SexBell, 1_000 + (idx as u64) * 500);
            assert_eq!(
                action,
                SupervisorAction::RestartWithBackoff {
                    attempt: idx + 1,
                    backoff_ms: expected_ms,
                    active_slot: HotswapSlot::SlotA,
                }
            );
        }
        assert_eq!(supervisor.service(ServiceId::SexBell).total_restarts, 4);
        assert_eq!(supervisor.service(ServiceId::SexBell).active_slot, HotswapSlot::SlotA);

        // Once SexBell runs healthy past RESTART_WINDOW_MS, budget resets cleanly.
        supervisor.record_healthy(ServiceId::SexBell, 100_000);
        let post_window = supervisor.on_service_crash(ServiceId::SexBell, 101_000);
        assert_eq!(
            post_window,
            SupervisorAction::RestartWithBackoff {
                attempt: 1,
                backoff_ms: BASE_BACKOFF_MS,
                active_slot: HotswapSlot::SlotA,
            }
        );

        // 2. Persistent crash loop on SexDisplay exhausts MAX_RESTARTS_PER_WINDOW (4)
        //    on the 5th crash inside the window -> triggers safe A/B hotswap SlotA -> SlotB!
        for i in 0..MAX_RESTARTS_PER_WINDOW {
            let act = supervisor.on_service_crash(ServiceId::SexDisplay, 5_000 + (i as u64) * 1_000);
            assert!(matches!(act, SupervisorAction::RestartWithBackoff { .. }));
        }
        let hotswap_action = supervisor.on_service_crash(ServiceId::SexDisplay, 9_500);
        assert_eq!(
            hotswap_action,
            SupervisorAction::TriggerAbHotswapFallback {
                from_slot: HotswapSlot::SlotA,
                to_slot: HotswapSlot::SlotB,
                crashes_in_window: MAX_RESTARTS_PER_WINDOW + 1,
            }
        );
        assert_eq!(
            supervisor.service(ServiceId::SexDisplay).active_slot,
            HotswapSlot::SlotB
        );
        assert_eq!(supervisor.service(ServiceId::SexDisplay).total_hotswaps, 1);

        // 3. If even SlotB enters an infinite crash loop, supervisor quarantines it
        //    into safe mode instead of thrashing forever.
        for i in 0..MAX_RESTARTS_PER_WINDOW {
            let act = supervisor.on_service_crash(ServiceId::SexDisplay, 12_000 + (i as u64) * 500);
            assert!(matches!(
                act,
                SupervisorAction::RestartWithBackoff {
                    active_slot: HotswapSlot::SlotB,
                    ..
                }
            ));
        }
        let quarantine = supervisor.on_service_crash(ServiceId::SexDisplay, 15_000);
        assert_eq!(
            quarantine,
            SupervisorAction::QuarantinedSafeMode {
                active_slot: HotswapSlot::SlotB,
            }
        );
        // Subsequent crashes remain quarantined (bounded CPU/IO, zero infinite loop).
        assert_eq!(
            supervisor.on_service_crash(ServiceId::SexDisplay, 15_500),
            SupervisorAction::QuarantinedSafeMode {
                active_slot: HotswapSlot::SlotB,
            }
        );
    }

    // =========================================================================
    // 7. SexDisplay HDR10 & Client Quota Exhaustion Chaos Recovery
    // =========================================================================

    #[test]
    fn chaos_sexdisplay_hdr10_and_quota_exhaustion_recovery() {
        let mut reg = SurfaceSwapchainRegistry::new();
        let rogue_client = 999u32;

        let cfg = make_webgpu_config(
            rogue_client,
            640,
            480,
            SurfaceFormat::Bgra8UnormSrgb,
            VrrTargetRate::Hz60,
            None,
        );
        let req = cfg
            .format
            .required_buffer_bytes(cfg.height, cfg.stride_bytes)
            .unwrap();

        let mut rogue_sids = Vec::new();
        for i in 0..MAX_SURFACES_PER_CLIENT {
            let sid = reg
                .create_surface(cfg, make_dmabuf_backings(req, 10_000 + (i as u64) * 4))
                .unwrap();
            rogue_sids.push(sid);
        }
        assert_eq!(reg.client_surface_count(rogue_client), MAX_SURFACES_PER_CLIENT);

        // 17th surface from rogue client is rejected.
        assert_eq!(
            reg.create_surface(cfg, make_dmabuf_backings(req, 90_000)),
            Err(SwapchainError::ClientQuotaExceeded {
                client_id: rogue_client,
                limit: MAX_SURFACES_PER_CLIENT
            })
        );

        // Rogue client crashes -> compositor reaps all of its surfaces.
        for sid in rogue_sids {
            reg.destroy_surface(sid).unwrap();
        }
        assert_eq!(reg.client_surface_count(rogue_client), 0);
        assert_eq!(reg.total_surfaces(), 0);

        // Invalid HDR10 metadata on P010Hdr10 (missing bt2020_pq) still fails closed.
        let bad_hdr_cfg = make_webgpu_config(
            rogue_client,
            1920,
            1080,
            SurfaceFormat::P010Hdr10,
            VrrTargetRate::Hz240,
            Some(Hdr10Metadata::new(1000, 400, false)),
        );
        let hdr_req = bad_hdr_cfg
            .format
            .required_buffer_bytes(bad_hdr_cfg.height, bad_hdr_cfg.stride_bytes)
            .unwrap();
        assert_eq!(
            reg.create_surface(bad_hdr_cfg, make_dmabuf_backings(hdr_req, 20_000)),
            Err(SwapchainError::InvalidHdr10Metadata)
        );

        // Valid P010Hdr10 240Hz surface registers cleanly after quota recovery.
        let good_hdr_cfg = make_webgpu_config(
            rogue_client,
            1920,
            1080,
            SurfaceFormat::P010Hdr10,
            VrrTargetRate::Hz240,
            Some(Hdr10Metadata::new(1000, 400, true)),
        );
        let sid = reg
            .create_surface(good_hdr_cfg, make_dmabuf_backings(hdr_req, 20_100))
            .unwrap();
        let slot = reg.acquire_back_buffer(sid).unwrap();
        let receipt = reg
            .present_with_fence(sid, slot, SyncFence::new(1, 4_167), &[], None)
            .unwrap();
        assert!(receipt.latched_as_front);
        assert_eq!(receipt.hdr10.unwrap().max_cll, 1000);
    }

    // =========================================================================
    // 8. SexBell Ring Overrun/Underrun Storm & Q15 Soft-Clip + AEC Alignment
    // =========================================================================

    #[test]
    fn chaos_sexbell_ring_overrun_underrun_storm_and_aec_alignment() {
        let mut bridge = WebRtcVoiceBridge::new(4, 4, ShutterState::Open);
        bridge.open_tab(1).unwrap();
        bridge.open_tab(2).unwrap();
        bridge.open_tab(3).unwrap();

        // Flood tab 1 render ring past its 4-quantum capacity to induce overruns.
        let hot_pos = [31_000i16; WEBRTC_QUANTUM_SAMPLES];
        let mut accepted = 0usize;
        let mut rejected = 0usize;
        for _ in 0..10 {
            if bridge.push_tab_render(1, &hot_pos).unwrap() {
                accepted += 1;
            } else {
                rejected += 1;
            }
        }
        assert_eq!(accepted, 4);
        assert_eq!(rejected, 6);

        // Feed tabs 2 & 3 with hot positive samples so raw sum is +93_000 (3x full-scale).
        bridge.push_tab_render(2, &hot_pos).unwrap();
        bridge.push_tab_render(3, &hot_pos).unwrap();

        let mic = tone_quantum(9_000);
        let tick0 = bridge.process_duplex_quantum(&mic, None);
        // Saturating soft-clipper MUST stay in (SOFT_CLIP_KNEE_Q15..=i16::MAX], zero wraparound.
        for &s in &tick0.master_render_q15 {
            assert!(s > SOFT_CLIP_KNEE_Q15 as i16 && s <= i16::MAX);
        }
        assert_eq!(tick0.far_end_ref_q15, tick0.master_render_q15);

        // Verify AEC reference sequence alignment on tab 1.
        let aec0 = bridge.pop_tab_capture_aec(1).unwrap();
        assert_eq!(aec0.seq, tick0.seq);
        assert_eq!(aec0.far_end_ref_q15, tick0.far_end_ref_q15);
        assert_eq!(aec0.near_end_mic_q15, mic);

        // Induce capture underrun on tab 1 (no more queued capture quanta).
        let underrun_aec = bridge.pop_tab_capture_aec(1).unwrap();
        assert!(underrun_aec.capture_underrun);
        assert_eq!(underrun_aec.near_end_mic_q15, SILENT_QUANTUM);

        // Close and reopen tab 1 after storm -> clean zeroed state.
        bridge.close_tab(1).unwrap();
        bridge.open_tab(1).unwrap();
        bridge.set_tab_volume_q15(1, (Q15_ONE / 2) as u16).unwrap();
        let st = bridge.stats();
        assert_eq!(st.active_tabs, 3);
    }

    // =========================================================================
    // 9. SexFiles Global Disk-Pressure Eviction Preserves Persistent Origins
    // =========================================================================

    #[test]
    fn chaos_sexfiles_disk_pressure_eviction_preserves_persistent_origin() {
        // Tight global capacity (1024 bytes) to trigger deterministic LRU eviction.
        let mut vault = WebStorageVault::new(test_master_key(0x77), 1024, 1024);

        let persistent = "https://vault.persistent.example";
        let transient = "https://news.transient.example";

        vault.grant_persistent_storage(persistent).unwrap();

        // Store 400-byte OPFS record in persistent origin (400 + 28 = 428 bytes).
        let critical_data = vec![0xA5u8; 400];
        vault
            .put(persistent, StorageBucketKind::Opfs, "db/master", &critical_data)
            .unwrap();

        // Fill remaining space with transient HttpCache (200+28=228) & CacheStorage (200+28=228).
        vault
            .put(transient, StorageBucketKind::HttpCache, "img/banner", &vec![0x11u8; 200])
            .unwrap();
        vault
            .put(transient, StorageBucketKind::CacheStorage, "sw/bundle", &vec![0x22u8; 200])
            .unwrap();
        assert_eq!(vault.stats().total_used_bytes, 428 + 228 + 228);

        // Write a 300-byte (328 accounted) record for persistent origin -> forces eviction!
        let second_critical = vec![0x5Au8; 300];
        let report = vault
            .put(persistent, StorageBucketKind::IndexedDb, "db/wal", &second_critical)
            .unwrap();
        // HttpCache must be evicted first!
        assert!(report.evicted_http_cache >= 1);
        assert_eq!(report.evicted_opfs, 0);

        // Persistent origin data MUST survive untouched.
        assert_eq!(
            vault.get(persistent, StorageBucketKind::Opfs, "db/master").unwrap(),
            critical_data
        );
        assert_eq!(
            vault
                .get(persistent, StorageBucketKind::IndexedDb, "db/wal")
                .unwrap(),
            second_critical
        );

        // Now even if transient tries to allocate 500 bytes (528 accounted, within its
        // per-origin quota of 1024 but exceeding remaining global capacity after persistent's
        // 756 bytes), persistent origin is NEVER evicted and GlobalCapacityExceeded is returned.
        let overflow = vault.put(
            transient,
            StorageBucketKind::IndexedDb,
            "huge",
            &vec![0xFFu8; 500],
        );
        assert!(matches!(
            overflow,
            Err(WebStorageError::GlobalCapacityExceeded { .. })
        ));
        assert_eq!(
            vault.get(persistent, StorageBucketKind::Opfs, "db/master").unwrap(),
            critical_data
        );
    }

    // =========================================================================
    // 10. SexNet Flow-Control Backpressure & CoDel Congestion Storm
    // =========================================================================

    #[test]
    fn chaos_sexnet_flow_control_backpressure_and_codel_congestion_storm() {
        let mut net = KaleidoscopeNetBridge::new(6, 128);
        let pub_ip = IpAddr::v4(93, 184, 216, 34);
        net.cache_dns_positive("stream.example", vec![pub_ip], DnsProtocol::DoQ, 60_000, 1_000);

        let bg = net
            .open_stream(
                OriginKey::https("stream.example"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::BackgroundFetch,
                AlpnProtocol::Http3,
                1_000,
            )
            .unwrap();
        let interactive = net
            .open_stream(
                OriginKey::https("stream.example"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http3,
                1_000,
            )
            .unwrap();

        // Exhaust interactive stream's 128-byte send window -> triggers FlowControlBackpressure.
        let n = net.send_on_stream(interactive, &[0x42u8; 200], 1_000).unwrap();
        assert_eq!(n, 128);
        assert!(matches!(
            net.send_on_stream(interactive, b"blocked", 1_100),
            Err(TransportError::FlowControlBackpressure { .. })
        ));
        assert_eq!(net.stats().backpressure_stalls, 1);

        // Enqueue multiple stale BackgroundFetch frames across CoDel sojourn threshold.
        for _ in 0..4 {
            net.grant_send_window(bg, 64).unwrap();
            net.send_on_stream(bg, &[0x11u8; 32], 1_000).unwrap();
        }

        // InteractiveDocument frame MUST be dequeued strictly ahead of BackgroundFetch.
        let first = net.poll_next_egress_frame(2_000).unwrap();
        assert_eq!(first.qos_class, TransportQoSClass::InteractiveDocument);

        // Advance time past CoDel target + CODEL_INTERVAL_US to trigger congestion drops.
        let _ = net.poll_next_egress_frame(50_000);
        let _ = net.poll_next_egress_frame(50_000 + CODEL_INTERVAL_US + 10_000);
        assert!(net.stats().codel_drops >= 1);

        // Replenish interactive stream window -> recovers immediately from backpressure.
        let new_win = net.grant_send_window(interactive, 128).unwrap();
        assert_eq!(new_win, 128);
        assert_eq!(
            net.send_on_stream(interactive, b"resumed-ok", 200_000).unwrap(),
            10
        );
    }

    // =========================================================================
    // 11. Collar Confused-Deputy, Cross-Tab, Tampered & Insecure Token Storm
    // =========================================================================

    #[test]
    fn chaos_collar_confused_deputy_cross_tab_and_tampered_token_storm() {
        let mut broker = CollarWebPermissionsBroker::new(test_master_key(0x91));
        let now_ms = 50_000u64;

        // Insecure HTTP origin MUST be unconditionally denied for sensitive permissions.
        assert_eq!(
            broker.set_grant(
                "http://evil.example",
                WebPermission::Camera,
                GrantScope::AllowAlways,
                Some(1),
                now_ms,
            ),
            Err(DenyReason::InsecureContext)
        );
        assert_eq!(
            broker.start_media_stream(
                "http://evil.example",
                1,
                MediaStreamKind::Camera,
                None,
                false,
                now_ms,
            ),
            Err(StreamStartError::InsecureContext)
        );

        // Mint valid AllowOnce token for tab 10 on https://trusted.example.
        broker
            .set_grant(
                "https://trusted.example",
                WebPermission::Microphone,
                GrantScope::AllowOnce,
                Some(10),
                now_ms,
            )
            .unwrap();
        let tok = match broker.request_permission(
            "https://trusted.example",
            WebPermission::Microphone,
            10,
            now_ms,
        ) {
            PermissionDecision::Granted(t) => t,
            other => panic!("expected grant, got {other:?}"),
        };

        // Cross-origin replay rejected.
        assert_eq!(
            broker.verify_token(&tok, "https://attacker.example", WebPermission::Microphone, 10, now_ms),
            Err(TokenError::OriginMismatch)
        );
        // Cross-tab replay rejected.
        assert_eq!(
            broker.verify_token(&tok, "https://trusted.example", WebPermission::Microphone, 11, now_ms),
            Err(TokenError::TabMismatch)
        );
        // Cross-permission escalation rejected.
        assert_eq!(
            broker.verify_token(&tok, "https://trusted.example", WebPermission::Camera, 10, now_ms),
            Err(TokenError::PermissionMismatch)
        );
        // Tampered HMAC signature rejected.
        let mut tampered = tok.clone();
        tampered.signature[0] ^= 0x01;
        assert_eq!(
            broker.verify_token(&tampered, "https://trusted.example", WebPermission::Microphone, 10, now_ms),
            Err(TokenError::InvalidSignature)
        );
        // Expired token rejected.
        assert_eq!(
            broker.verify_token(
                &tok,
                "https://trusted.example",
                WebPermission::Microphone,
                10,
                tok.expires_at_ms + 1,
            ),
            Err(TokenError::Expired)
        );

        // Legitimate first use succeeds, second use (replay) fails with AlreadyConsumed.
        assert_eq!(
            broker.verify_token(&tok, "https://trusted.example", WebPermission::Microphone, 10, now_ms),
            Ok(())
        );
        assert_eq!(
            broker.verify_token(&tok, "https://trusted.example", WebPermission::Microphone, 10, now_ms),
            Err(TokenError::AlreadyConsumed)
        );

        assert_eq!(broker.audit_ring().verify_chain(), Ok(()));
    }

    // =========================================================================
    // 12. Full Microkernel Simultaneous Blackout & Ordered Supervisor Recovery
    // =========================================================================

    #[test]
    fn chaos_full_microkernel_simultaneous_blackout_and_ordered_recovery() {
        let mut supervisor = MicrokernelSupervisor::new();
        let mut latch = KernelCollarShutterLatch::new_open();
        latch.engage_hardware_lock();

        // Simulate simultaneous fault across all 5 core microkernel services at t=50_000 ms.
        let blackout_order = [
            ServiceId::CollarBroker,
            ServiceId::SexFiles,
            ServiceId::SexNet,
            ServiceId::SexBell,
            ServiceId::SexDisplay,
        ];
        for svc in blackout_order {
            let act = supervisor.on_service_crash(svc, 50_000);
            assert_eq!(
                act,
                SupervisorAction::RestartWithBackoff {
                    attempt: 1,
                    backoff_ms: BASE_BACKOFF_MS,
                    active_slot: HotswapSlot::SlotA,
                }
            );
        }

        // Ordered recovery:
        // 1. CollarWebPermissionsBroker
        let mut collar = CollarWebPermissionsBroker::new(test_master_key(0xE1));
        collar.set_microphone_shutter(true, 50_100);
        assert!(collar.is_shutter_engaged_for(WebPermission::Microphone));

        // 2. SexFiles WebStorageVault
        let mut vault = WebStorageVault::with_defaults(test_master_key(0xE2));
        vault
            .put(
                "https://workspace.sexos.dev",
                StorageBucketKind::IndexedDb,
                "state/boot",
                b"recovered-ok",
            )
            .unwrap();
        assert_eq!(
            vault
                .get(
                    "https://workspace.sexos.dev",
                    StorageBucketKind::IndexedDb,
                    "state/boot"
                )
                .unwrap(),
            b"recovered-ok"
        );

        // 3. SexNet KaleidoscopeNetBridge (SSRF wall active by default)
        let mut net = KaleidoscopeNetBridge::default();
        net.cache_dns_positive(
            "imds.internal",
            vec![IpAddr::v4(169, 254, 169, 254)],
            DnsProtocol::DoQ,
            30_000,
            50_200,
        );
        assert_eq!(
            net.open_stream(
                OriginKey::https("imds.internal"),
                OriginTrust::UntrustedWeb,
                TransportQoSClass::InteractiveDocument,
                AlpnProtocol::Http3,
                50_200,
            ),
            Err(TransportError::SsrfMetadataBlocked(IpAddr::v4(
                169, 254, 169, 254
            )))
        );

        // 4. SexBell WebRtcVoiceBridge (hydrated fail-closed from hardware latch)
        let mut audio = latch.hydrate_voice_bridge(8, 8);
        audio.open_tab(7).unwrap();
        let tick = audio.process_duplex_quantum(&tone_quantum(20_000), None);
        assert!(tick.shutter_closed);
        assert_eq!(tick.gated_mic_q15, SILENT_QUANTUM);

        // 5. SexDisplay SurfaceSwapchainRegistry
        let mut display = SurfaceSwapchainRegistry::new();
        let cfg = make_webgpu_config(
            7,
            1920,
            1080,
            SurfaceFormat::Bgra8UnormSrgb,
            VrrTargetRate::Hz120,
            None,
        );
        let req = cfg
            .format
            .required_buffer_bytes(cfg.height, cfg.stride_bytes)
            .unwrap();
        let sid = display
            .create_surface(cfg, make_dmabuf_backings(req, 77_000))
            .unwrap();
        let slot = display.acquire_back_buffer(sid).unwrap();
        let receipt = display
            .present_with_fence(sid, slot, SyncFence::new(1, 50_300_000), &[], None)
            .unwrap();
        assert!(receipt.latched_as_front);

        // Mark all 5 services healthy post-recovery.
        for svc in blackout_order {
            supervisor.record_healthy(svc, 120_000);
            assert!(!supervisor.service(svc).quarantined);
        }
        assert_eq!(collar.audit_ring().verify_chain(), Ok(()));
    }
}
