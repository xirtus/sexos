// SPDX-License-Identifier: GPL-3.0-only
//! Wave 36–37 Live-Plumbing Chaos & Security Formal Invariant Proof Suite (W37-L9).
//!
//! Directly verifies 5 real Wave 36 live-plumbing production Rust modules across
//! 15 formal security & reliability invariant `#[test]` proofs:
//!
//! 1. **Web Storage Store (`servers/sexfiles/src/web_storage_store.rs`)**
//!    - Cryptographic `clear_site_data` zero-recovery + per-origin key/epoch rotation
//!    - Exhaustive single-bit AEAD ciphertext/tag/nonce/AAD tamper refusal across all byte offsets
//!    - `PersistentStorage` eviction immunity under disk pressure & strict bucket eviction order
//! 2. **WebRTC Voice Bridge (`servers/sexbell/src/webrtc_voice_bridge.rs`)**
//!    - Hardware Collar Mic Shutter bit-exact `0` silence proof across randomized full-scale Q15 waveforms
//!    - Saturating Q15 multi-tab mix no-wraparound & polarity-preservation proof
//!    - Pre-shutter capture queue purge completeness (zero residual audio leakage)
//! 3. **Kaleidoscope Transport (`servers/sexnet/src/kaleidoscope_transport.rs`)**
//!    - Exhaustive SSRF blocking across loopback (`127.0.0.0/8`, `::1`), RFC 1918, CGNAT, ULA,
//!      link-local, cloud metadata (`169.254.169.254`, `fd00:ec2::254`), and IPv4-mapped IPv6
//!      (`::ffff:127.0.0.1`, etc.) bypasses
//!    - Multi-record DNS rebinding & metadata override refusal through `KaleidoscopeNetBridge`
//!    - Bounded flow-control window backpressure, strict QoS priority, & per-origin connection caps
//! 4. **WebGPU Surface Bridge (`servers/sexdisplay/src/webgpu_surface_bridge.rs`)**
//!    - Triple-buffer synchronization fence strict monotonicity & timestamp regression refusal
//!    - Double-present, unacquired-slot, retired-slot, & duplicate-backing refusal
//!    - Per-client surface quota enforcement & cross-client isolation
//! 5. **Tether X9 WireGuard Tunnel (`apps/tether/src/x9_wireguard_tunnel.rs`)**
//!    - 64-bit sliding anti-replay window rejecting all duplicates & stale seqs across 500 packets
//!    - Exhaustive single-bit ChaCha20 + HMAC-SHA256-128 tamper refusal with zero replay-window pollution
//!    - Cross-epoch & wrong-secret isolation + strict priority & MTU invariants
//!
//! Host-runnable standalone:
//! ```text
//! rustc --edition=2021 --test -D warnings tests/formal_chaos_ota_invariants.rs -o /tmp/w37_l9_formal && /tmp/w37_l9_formal
//! ```

extern crate alloc;

#[allow(dead_code)]
#[path = "../servers/sexfiles/src/web_storage_store.rs"]
mod web_storage_store;

#[allow(dead_code)]
#[path = "../servers/sexbell/src/webrtc_voice_bridge.rs"]
mod webrtc_voice_bridge;

#[allow(dead_code)]
#[path = "../servers/sexnet/src/kaleidoscope_transport.rs"]
mod kaleidoscope_transport;

#[allow(dead_code)]
#[path = "../servers/sexdisplay/src/webgpu_surface_bridge.rs"]
mod webgpu_surface_bridge;

#[allow(dead_code)]
#[path = "../apps/tether/src/x9_wireguard_tunnel.rs"]
mod x9_wireguard_tunnel;

/// Deterministic SplitMix64 PRNG for reproducible formal property proofs.
struct Rng {
    state: u64,
}

impl Rng {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_u8(&mut self) -> u8 {
        (self.next_u64() >> 56) as u8
    }

    fn next_i16(&mut self) -> i16 {
        (self.next_u64() >> 48) as i16
    }

    fn fill_bytes(&mut self, buf: &mut [u8]) {
        for b in buf.iter_mut() {
            *b = self.next_u8();
        }
    }

    fn random_vec(&mut self, len: usize) -> Vec<u8> {
        let mut v = vec![0u8; len];
        self.fill_bytes(&mut v);
        v
    }
}

// ============================================================================
// Proof Group 1: Web Storage Store (`servers/sexfiles/src/web_storage_store.rs`)
// ============================================================================

#[test]
fn proof_web_storage_clear_site_data_zero_recovery_and_key_rotation() {
    use web_storage_store::{StorageBucketKind, WebStorageError, WebStorageVault};

    let master_key = [0x4Du8; 32];
    let mut vault = WebStorageVault::with_defaults(master_key);

    let target = "https://sensitive.kaleidoscope.example";
    let bystander = "https://bystander.kaleidoscope.example";
    let buckets = [
        StorageBucketKind::IndexedDb,
        StorageBucketKind::HttpCache,
        StorageBucketKind::CacheStorage,
        StorageBucketKind::Opfs,
    ];

    // Seed bystander origin (must remain completely untouched by target's clear_site_data).
    vault
        .put(
            bystander,
            StorageBucketKind::IndexedDb,
            "session",
            b"bystander-secret-payload",
        )
        .unwrap();

    // Seed target origin across all 4 storage buckets and capture raw encrypted snapshots.
    let mut captured_records = Vec::new();
    for (idx, &bucket) in buckets.iter().enumerate() {
        let key = format!("item-{idx}");
        let pt = format!("confidential-origin-data-bucket-{idx}").into_bytes();
        vault.put(target, bucket, &key, &pt).unwrap();
        let raw = vault
            .raw_record(target, bucket, &key)
            .expect("record must exist")
            .clone();
        assert_eq!(raw.key_epoch, 1);
        assert_eq!(vault.open_raw_record(&raw).unwrap(), pt);
        captured_records.push((bucket, key, pt, raw));
    }

    let before_quota = vault.origin_quota(target).unwrap();
    assert_eq!(before_quota.key_epoch, 1);
    assert!(before_quota.used_bytes > 0);

    // Execute cryptographic clear_site_data(target).
    let report = vault.clear_site_data(target).unwrap();
    assert_eq!(report.purged_records, 4);
    assert_eq!(report.freed_bytes, before_quota.used_bytes);
    assert_eq!(report.previous_key_epoch, 1);
    assert_eq!(report.new_key_epoch, 2);

    let after_quota = vault.origin_quota(target).unwrap();
    assert_eq!(after_quota.used_bytes, 0);
    assert_eq!(after_quota.key_epoch, 2);
    for &bucket in &buckets {
        assert!(vault.list_keys(target, bucket).is_empty());
    }

    // Proof 1: Direct get() and detached open_raw_record() MUST refuse recovery.
    for (bucket, key, pt, raw) in &captured_records {
        assert_eq!(vault.get(target, *bucket, key), Err(WebStorageError::NotFound));
        assert_eq!(
            vault.open_raw_record(raw),
            Err(WebStorageError::KeyEpochMismatch {
                record_epoch: 1,
                current_epoch: 2,
            })
        );

        // Proof 2: Even if an attacker rewrites the detached record's key_epoch to 2,
        // the rotated per-origin salt & derived subkeys MUST reject authentication.
        let mut forged = raw.clone();
        forged.key_epoch = 2;
        assert_eq!(
            vault.open_raw_record(&forged),
            Err(WebStorageError::AuthenticationFailed)
        );

        // Proof 3: Re-writing identical plaintext under epoch 2 produces distinct ciphertext/tag.
        vault.put(target, *bucket, key, pt).unwrap();
        let new_raw = vault.raw_record(target, *bucket, key).unwrap();
        assert_eq!(new_raw.key_epoch, 2);
        assert_ne!(new_raw.ciphertext, raw.ciphertext);
        assert_ne!(new_raw.tag, raw.tag);
        assert_eq!(vault.get(target, *bucket, key).unwrap(), *pt);
    }

    // Proof 4: Repeated consecutive clear_site_data calls monotonically rotate epochs
    // and never weaken bystander isolation.
    let rep2 = vault.clear_site_data(target).unwrap();
    assert_eq!(rep2.previous_key_epoch, 2);
    assert_eq!(rep2.new_key_epoch, 3);
    let rep3 = vault.clear_site_data(target).unwrap();
    assert_eq!(rep3.previous_key_epoch, 3);
    assert_eq!(rep3.new_key_epoch, 4);

    assert_eq!(
        vault
            .get(bystander, StorageBucketKind::IndexedDb, "session")
            .unwrap(),
        b"bystander-secret-payload"
    );
}

#[test]
fn proof_web_storage_aead_single_bit_tamper_refusal_all_offsets() {
    use web_storage_store::{StorageBucketKind, WebStorageError, WebStorageVault};

    let mut rng = Rng::new(0x5E7F_11E5_AEAD_0001);
    let mut master_key = [0u8; 32];
    rng.fill_bytes(&mut master_key);
    let mut vault = WebStorageVault::with_defaults(master_key);

    let origin = "https://aead-proof.example";
    let other_origin = "https://other-origin.example";
    vault
        .put(other_origin, StorageBucketKind::Opfs, "anchor", b"seed")
        .unwrap();

    let lengths = [0usize, 1, 15, 16, 31, 64, 97];
    let buckets = [
        StorageBucketKind::IndexedDb,
        StorageBucketKind::HttpCache,
        StorageBucketKind::CacheStorage,
        StorageBucketKind::Opfs,
    ];

    for (case_idx, &len) in lengths.iter().enumerate() {
        let bucket = buckets[case_idx % buckets.len()];
        let key = format!("blob-{len}");
        let pt = rng.random_vec(len);

        vault.put(origin, bucket, &key, &pt).unwrap();
        assert_eq!(vault.get(origin, bucket, &key).unwrap(), pt);

        let baseline = vault.raw_record(origin, bucket, &key).unwrap().clone();
        assert_eq!(vault.open_raw_record(&baseline).unwrap(), pt);

        // 1. Exhaustive single-bit flip across EVERY byte of ciphertext.
        for byte_idx in 0..baseline.ciphertext.len() {
            for bit in 0..8u8 {
                let mut tampered = baseline.clone();
                tampered.ciphertext[byte_idx] ^= 1u8 << bit;
                assert_eq!(
                    vault.open_raw_record(&tampered),
                    Err(WebStorageError::AuthenticationFailed),
                    "Failed to reject ciphertext bit flip at len={len} byte={byte_idx} bit={bit}"
                );
            }
        }

        // 2. Exhaustive single-bit flip across EVERY byte of the 128-bit HMAC tag.
        for byte_idx in 0..baseline.tag.len() {
            for bit in 0..8u8 {
                let mut tampered = baseline.clone();
                tampered.tag[byte_idx] ^= 1u8 << bit;
                assert_eq!(
                    vault.open_raw_record(&tampered),
                    Err(WebStorageError::AuthenticationFailed),
                    "Failed to reject tag bit flip at len={len} byte={byte_idx} bit={bit}"
                );
            }
        }

        // 3. Exhaustive single-bit flip across EVERY byte of the 96-bit nonce.
        for byte_idx in 0..baseline.nonce.len() {
            for bit in 0..8u8 {
                let mut tampered = baseline.clone();
                tampered.nonce[byte_idx] ^= 1u8 << bit;
                assert_eq!(
                    vault.open_raw_record(&tampered),
                    Err(WebStorageError::AuthenticationFailed),
                    "Failed to reject nonce bit flip at len={len} byte={byte_idx} bit={bit}"
                );
            }
        }

        // 4. Cross-bucket, cross-key, and cross-origin AAD binding refusal.
        let mut wrong_bucket = baseline.clone();
        wrong_bucket.bucket = buckets[(case_idx + 1) % buckets.len()];
        assert_eq!(
            vault.open_raw_record(&wrong_bucket),
            Err(WebStorageError::AuthenticationFailed)
        );

        let mut wrong_key = baseline.clone();
        wrong_key.key.push_str("-mut");
        assert_eq!(
            vault.open_raw_record(&wrong_key),
            Err(WebStorageError::AuthenticationFailed)
        );

        let mut wrong_origin = baseline.clone();
        wrong_origin.origin = other_origin.to_string();
        assert_eq!(
            vault.open_raw_record(&wrong_origin),
            Err(WebStorageError::AuthenticationFailed)
        );
    }

    // 5. In-place disk bit-flip detected on live get() and tracked in stats.
    let auth_before = vault.stats().total_auth_failures;
    let rec_mut = vault
        .raw_record_mut(origin, StorageBucketKind::Opfs, "blob-16")
        .unwrap();
    rec_mut.ciphertext[0] ^= 0x01;
    assert_eq!(
        vault.get(origin, StorageBucketKind::Opfs, "blob-16"),
        Err(WebStorageError::AuthenticationFailed)
    );
    assert_eq!(vault.stats().total_auth_failures, auth_before + 1);
}

#[test]
fn proof_web_storage_persistent_eviction_immunity_and_priority_order() {
    use web_storage_store::{
        record_storage_bytes, StorageBucketKind, WebStorageError, WebStorageVault,
    };

    let unit_len = 100usize;
    let unit_bytes = record_storage_bytes(unit_len); // 128 bytes per record
    // Global capacity fits exactly 8 records (1024 bytes).
    let mut vault = WebStorageVault::new([0x77u8; 32], unit_bytes * 8, unit_bytes * 6);

    let persistent_origin = "https://persistent-app.example";
    let ephemeral_origin = "https://ephemeral-site.example";
    let pressure_origin = "https://pressure-writer.example";

    vault.grant_persistent_storage(persistent_origin).unwrap();
    assert!(vault.origin_quota(persistent_origin).unwrap().persistent_storage);

    // Fill 4 records in the PersistentStorage origin (one in each bucket).
    let all_buckets = [
        StorageBucketKind::HttpCache,
        StorageBucketKind::CacheStorage,
        StorageBucketKind::IndexedDb,
        StorageBucketKind::Opfs,
    ];
    for (i, &bucket) in all_buckets.iter().enumerate() {
        let payload = vec![0xA0u8 + i as u8; unit_len];
        vault
            .put(persistent_origin, bucket, "pinned", &payload)
            .unwrap();
    }

    // Fill 4 records in the non-persistent origin (one in each bucket).
    for (i, &bucket) in all_buckets.iter().enumerate() {
        let payload = vec![0xB0u8 + i as u8; unit_len];
        vault
            .put(ephemeral_origin, bucket, "evictable", &payload)
            .unwrap();
    }
    assert_eq!(vault.stats().total_records, 8);
    assert_eq!(vault.stats().total_used_bytes, unit_bytes * 8);

    // 1. Trigger 1-record pressure: MUST evict ephemeral HttpCache first.
    let ev1 = vault
        .put(
            pressure_origin,
            StorageBucketKind::Opfs,
            "p1",
            &vec![0xC1u8; unit_len],
        )
        .unwrap();
    assert_eq!(ev1.evicted_records, 1);
    assert_eq!(ev1.evicted_http_cache, 1);
    assert_eq!(
        vault.get(ephemeral_origin, StorageBucketKind::HttpCache, "evictable"),
        Err(WebStorageError::NotFound)
    );

    // 2. Trigger 2nd-record pressure: MUST evict ephemeral CacheStorage next.
    let ev2 = vault
        .put(
            pressure_origin,
            StorageBucketKind::Opfs,
            "p2",
            &vec![0xC2u8; unit_len],
        )
        .unwrap();
    assert_eq!(ev2.evicted_records, 1);
    assert_eq!(ev2.evicted_cache_storage, 1);

    // 3. Explicit extreme disk pressure (u64::MAX): may evict remaining non-persistent
    //    records, but MUST NEVER evict ANY record of the PersistentStorage origin.
    let ev_all = vault.evict_under_pressure(u64::MAX);
    assert!(ev_all.evicted_records >= 4);
    assert_eq!(vault.stats().total_records, 4);
    assert_eq!(vault.stats().total_used_bytes, unit_bytes * 4);

    for (i, &bucket) in all_buckets.iter().enumerate() {
        let expected = vec![0xA0u8 + i as u8; unit_len];
        assert_eq!(
            vault.get(persistent_origin, bucket, "pinned").unwrap(),
            expected,
            "PersistentStorage record in {:?} was illegally evicted!",
            bucket
        );
    }

    // 4. Writing a blob larger than remaining global headroom MUST fail with
    //    GlobalCapacityExceeded rather than evicting PersistentStorage records.
    let oversized = vec![0xEEu8; (unit_bytes as usize) * 5];
    vault
        .set_origin_quota(pressure_origin, unit_bytes * 10)
        .unwrap();
    let res = vault.put(pressure_origin, StorageBucketKind::IndexedDb, "huge", &oversized);
    assert!(matches!(res, Err(WebStorageError::GlobalCapacityExceeded { .. })));

    // Confirm all 4 persistent records survived unscathed.
    for (i, &bucket) in all_buckets.iter().enumerate() {
        let expected = vec![0xA0u8 + i as u8; unit_len];
        assert_eq!(
            vault.get(persistent_origin, bucket, "pinned").unwrap(),
            expected
        );
    }

    // 5. Per-origin quota enforcement: exceeding origin max_bytes returns QuotaExceededError.
    vault
        .set_origin_quota(ephemeral_origin, unit_bytes)
        .unwrap();
    let quota_err = vault.put(
        ephemeral_origin,
        StorageBucketKind::IndexedDb,
        "too-big",
        &vec![0x11u8; unit_len + 1],
    );
    assert!(matches!(
        quota_err,
        Err(WebStorageError::QuotaExceededError { .. })
    ));
}

// ============================================================================
// Proof Group 2: WebRTC Voice Bridge (`servers/sexbell/src/webrtc_voice_bridge.rs`)
// ============================================================================

#[test]
fn proof_webrtc_hardware_collar_mic_shutter_bit_exact_zero_silence() {
    use webrtc_voice_bridge::{
        HardwareMicShutter, Q15Quantum, ShutterState, VoiceBridgeError, WebRtcVoiceBridge,
        SILENT_QUANTUM, WEBRTC_QUANTUM_SAMPLES,
    };

    let mut rng = Rng::new(0xC011_A400_5407_7E41);
    let mut bridge = WebRtcVoiceBridge::new(4, 8, ShutterState::Open);
    bridge.open_tab(101).unwrap();
    bridge.open_tab(202).unwrap();

    // Engage Hardware Collar physical shutter lock.
    bridge.set_collar_hardware_lock(true);
    assert!(bridge.mic_shutter().is_closed());
    assert!(bridge.mic_shutter().is_collar_locked());

    // Software MUST NOT be able to reopen while hardware lock is engaged.
    assert_eq!(
        bridge.set_shutter_state(ShutterState::Open),
        Err(VoiceBridgeError::HardwareShutterLocked)
    );
    assert!(bridge.mic_shutter().is_closed());

    // Proof across 256 randomized & adversarial full-scale Q15 microphone waveforms.
    for trial in 0..256usize {
        let mut raw_mic: Q15Quantum = [0i16; WEBRTC_QUANTUM_SAMPLES];
        let mut far_end: Q15Quantum = [0i16; WEBRTC_QUANTUM_SAMPLES];

        match trial {
            0 => raw_mic.fill(i16::MAX),
            1 => raw_mic.fill(i16::MIN),
            2 => {
                for (i, s) in raw_mic.iter_mut().enumerate() {
                    *s = if i % 2 == 0 { i16::MAX } else { i16::MIN };
                }
            }
            _ => {
                for s in &mut raw_mic {
                    let v = rng.next_i16();
                    *s = if v == 0 { 1 } else { v };
                }
            }
        }
        for s in &mut far_end {
            *s = (rng.next_i16() / 4).clamp(-8_000, 8_000);
        }

        let res = bridge.process_duplex_quantum(&raw_mic, Some(&far_end));
        assert!(res.shutter_closed);
        assert_eq!(
            res.gated_mic_q15, SILENT_QUANTUM,
            "Hardware shutter leaked non-zero sample in gated_mic_q15 on trial {trial}"
        );
        assert_eq!(res.far_end_ref_q15, far_end);

        for tab_id in [101u64, 202u64] {
            let aec = bridge.pop_tab_capture_aec(tab_id).unwrap();
            assert!(aec.shutter_closed);
            assert!(!aec.capture_underrun);
            assert_eq!(
                aec.near_end_mic_q15, SILENT_QUANTUM,
                "Tab {tab_id} received non-zero mic sample while shutter closed on trial {trial}"
            );
            assert_eq!(aec.far_end_ref_q15, far_end);
        }
    }

    assert_eq!(bridge.mic_shutter().zeroed_quanta(), 256);

    // Direct HardwareMicShutter::enforce_on_capture invariant proof.
    let mut shutter = HardwareMicShutter::closed();
    for _ in 0..64 {
        let mut buf: Q15Quantum = [0; WEBRTC_QUANTUM_SAMPLES];
        for s in &mut buf {
            *s = rng.next_i16();
        }
        assert!(shutter.enforce_on_capture(&mut buf));
        assert_eq!(buf, SILENT_QUANTUM);
    }
    assert_eq!(shutter.zeroed_quanta(), 64);
}

#[test]
fn proof_webrtc_saturating_q15_mix_no_wraparound_or_polarity_inversion() {
    use webrtc_voice_bridge::{
        scale_q15, soft_clip_q15, Q15Quantum, ShutterState, WebRtcVoiceBridge, Q15_ONE,
        SOFT_CLIP_KNEE_Q15, WEBRTC_QUANTUM_SAMPLES,
    };

    // 1. Exhaustive pass-through proof inside [-SOFT_CLIP_KNEE_Q15, +SOFT_CLIP_KNEE_Q15].
    for x in -SOFT_CLIP_KNEE_Q15..=SOFT_CLIP_KNEE_Q15 {
        assert_eq!(soft_clip_q15(x), x as i16);
    }

    // 2. Monotonicity, odd symmetry, and strict no-wraparound across extreme overdrive.
    let probe_points: &[i32] = &[
        i32::MIN,
        -10_000_000,
        -262_144,
        -131_072,
        -65_536,
        -32_768,
        -28_673,
        -28_672,
        0,
        28_672,
        28_673,
        32_767,
        65_536,
        131_072,
        262_144,
        10_000_000,
        i32::MAX,
    ];
    for window in probe_points.windows(2) {
        let a = soft_clip_q15(window[0]);
        let b = soft_clip_q15(window[1]);
        assert!(
            a <= b,
            "soft_clip_q15 non-monotonic: f({})={} > f({})={}",
            window[0],
            a,
            window[1],
            b
        );
    }
    for &x in &[28_673i32, 32_767, 65_536, 262_144, 1_000_000, i32::MAX] {
        let pos = soft_clip_q15(x);
        let neg = soft_clip_q15(-x);
        assert!(pos >= SOFT_CLIP_KNEE_Q15 as i16);
        assert!(neg <= -(SOFT_CLIP_KNEE_Q15 as i16));
        assert_eq!(neg, -pos, "soft_clip_q15 broke odd symmetry at {x}");
    }

    // 3. scale_q15 never overflows or wraps across full-scale inputs & gains.
    for &sample in &[i16::MIN as i32, -32_767, -1, 0, 1, 32_767] {
        for &gain in &[0i32, 1, 16_384, Q15_ONE] {
            let scaled = scale_q15(sample, gain);
            if sample > 0 && gain > 0 {
                assert!(scaled >= 0);
            } else if sample < 0 && gain > 0 {
                assert!(scaled <= 0);
            }
            assert!(scaled.abs() <= 262_144);
        }
    }

    // 4. 8-tab + external far-end 9x full-scale overload mix: zero wraparound or polarity flip.
    let mut bridge = WebRtcVoiceBridge::new(8, 4, ShutterState::Open);
    for tab in 1..=8u64 {
        bridge.open_tab(tab).unwrap();
    }

    let pos_full: Q15Quantum = [i16::MAX; WEBRTC_QUANTUM_SAMPLES];
    let neg_full: Q15Quantum = [i16::MIN; WEBRTC_QUANTUM_SAMPLES];
    let mic_zero: Q15Quantum = [0; WEBRTC_QUANTUM_SAMPLES];

    for tab in 1..=8u64 {
        assert!(bridge.push_tab_render(tab, &pos_full).unwrap());
    }
    let res_pos = bridge.process_duplex_quantum(&mic_zero, Some(&pos_full));
    for (i, &s) in res_pos.master_render_q15.iter().enumerate() {
        assert!(
            s >= SOFT_CLIP_KNEE_Q15 as i16,
            "Positive 9x overload wrapped/inverted at sample {i}: {s}"
        );
    }

    for tab in 1..=8u64 {
        assert!(bridge.push_tab_render(tab, &neg_full).unwrap());
    }
    let res_neg = bridge.process_duplex_quantum(&mic_zero, Some(&neg_full));
    for (i, &s) in res_neg.master_render_q15.iter().enumerate() {
        assert!(
            s <= -(SOFT_CLIP_KNEE_Q15 as i16),
            "Negative 9x overload wrapped/inverted at sample {i}: {s}"
        );
    }

    // 5. Randomized multi-tab coherent-polarity overload trials.
    let mut rng = Rng::new(0x5A70_4A7E_0015_0002);
    for _ in 0..64 {
        let mut sign_mask = [true; WEBRTC_QUANTUM_SAMPLES];
        for flag in &mut sign_mask {
            *flag = (rng.next_u8() & 1) == 0;
        }
        for tab in 1..=8u64 {
            let mut q = [0i16; WEBRTC_QUANTUM_SAMPLES];
            for i in 0..WEBRTC_QUANTUM_SAMPLES {
                let mag = 16_000i16 + (rng.next_u8() as i16) * 60;
                q[i] = if sign_mask[i] { mag } else { -mag };
            }
            assert!(bridge.push_tab_render(tab, &q).unwrap());
        }
        let res = bridge.process_duplex_quantum(&mic_zero, None);
        for i in 0..WEBRTC_QUANTUM_SAMPLES {
            if sign_mask[i] {
                assert!(
                    res.master_render_q15[i] > 0,
                    "Coherent positive mix inverted at {i}"
                );
            } else {
                assert!(
                    res.master_render_q15[i] < 0,
                    "Coherent negative mix inverted at {i}"
                );
            }
        }
    }
}

#[test]
fn proof_webrtc_pre_shutter_capture_queue_purge_completeness() {
    use webrtc_voice_bridge::{
        Q15Quantum, ShutterState, WebRtcVoiceBridge, SILENT_QUANTUM, WEBRTC_QUANTUM_SAMPLES,
    };

    for use_hardware_lock in [false, true] {
        let mut bridge = WebRtcVoiceBridge::new(4, 8, ShutterState::Open);
        let tabs = [10u64, 20, 30, 40];
        for &tab in &tabs {
            bridge.open_tab(tab).unwrap();
        }

        // Queue 6 consecutive non-zero full-scale mic capture quanta while shutter is open.
        for frame in 1..=6i16 {
            let mut mic: Q15Quantum = [0; WEBRTC_QUANTUM_SAMPLES];
            for (i, s) in mic.iter_mut().enumerate() {
                *s = frame.wrapping_mul(4000).wrapping_add(i as i16);
            }
            let res = bridge.process_duplex_quantum(&mic, None);
            assert!(!res.shutter_closed);
            assert_eq!(res.gated_mic_q15, mic);
        }

        for &tab in &tabs {
            assert_eq!(
                bridge.slot_by_tab(tab).unwrap().duplex().stats().capture_queued_quanta,
                6
            );
        }

        // Close shutter (either software close or physical Hardware Collar lock).
        if use_hardware_lock {
            bridge.set_collar_hardware_lock(true);
        } else {
            bridge.set_shutter_state(ShutterState::Closed).unwrap();
        }

        // Proof 1: Every active tab's capture ring MUST be immediately drained to 0 queued quanta.
        for &tab in &tabs {
            assert_eq!(
                bridge.slot_by_tab(tab).unwrap().duplex().stats().capture_queued_quanta,
                0,
                "Tab {tab} retained queued pre-shutter capture frames (hw_lock={use_hardware_lock})"
            );
        }

        // Proof 2: Popping from every tab yields underrun + bit-exact silence.
        for &tab in &tabs {
            let aec = bridge.pop_tab_capture_aec(tab).unwrap();
            assert!(aec.shutter_closed);
            assert!(aec.capture_underrun);
            assert_eq!(aec.near_end_mic_q15, SILENT_QUANTUM);
        }

        // Proof 3: After reopening (releasing hardware lock if set), ZERO pre-shutter
        // audio samples may resurface from any ring slot.
        if use_hardware_lock {
            bridge.set_collar_hardware_lock(false);
        }
        bridge.set_shutter_state(ShutterState::Open).unwrap();

        for &tab in &tabs {
            for _ in 0..8 {
                let aec = bridge.pop_tab_capture_aec(tab).unwrap();
                assert!(aec.capture_underrun);
                assert_eq!(
                    aec.near_end_mic_q15, SILENT_QUANTUM,
                    "Residual pre-shutter audio resurfaced on tab {tab} after reopening!"
                );
            }
        }
    }
}

// ============================================================================
// Proof Group 3: Kaleidoscope Transport (`servers/sexnet/src/kaleidoscope_transport.rs`)
// ============================================================================

fn ipv4_mapped_v6(a: u8, b: u8, c: u8, d: u8) -> kaleidoscope_transport::IpAddr {
    kaleidoscope_transport::IpAddr::v6([
        0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF, a, b, c, d,
    ])
}

#[test]
fn proof_kaleidoscope_ssrf_exhaustive_ip_range_and_ipv4_mapped_blocking() {
    use kaleidoscope_transport::{CollarEgressPolicy, IpAddr, OriginTrust, TransportError};

    let policy = CollarEgressPolicy::new();

    // 1. Loopback (127.0.0.0/8, ::1, and ::ffff:127.0.0.0/8).
    let loopback_ips = [
        IpAddr::v4(127, 0, 0, 0),
        IpAddr::v4(127, 0, 0, 1),
        IpAddr::v4(127, 1, 2, 3),
        IpAddr::v4(127, 255, 255, 255),
        IpAddr::v6([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
        ipv4_mapped_v6(127, 0, 0, 1),
        ipv4_mapped_v6(127, 128, 0, 1),
        ipv4_mapped_v6(127, 255, 255, 254),
    ];
    for ip in loopback_ips {
        assert!(ip.is_loopback(), "{ip:?} must classify as loopback");
        assert!(ip.is_ssrf_blocked(), "{ip:?} must be SSRF-blocked");
        assert_eq!(
            policy.check_egress("attacker.example", ip, OriginTrust::UntrustedWeb),
            Err(TransportError::SsrfPrivateIpBlocked(ip))
        );
    }

    // 2. Unspecified (0.0.0.0, ::, ::ffff:0.0.0.0).
    for ip in [IpAddr::v4(0, 0, 0, 0), IpAddr::v6([0; 16]), ipv4_mapped_v6(0, 0, 0, 0)] {
        assert!(ip.is_unspecified());
        assert!(ip.is_ssrf_blocked());
        assert_eq!(
            policy.check_egress("attacker.example", ip, OriginTrust::UntrustedWeb),
            Err(TransportError::SsrfPrivateIpBlocked(ip))
        );
    }

    // 3. RFC 1918 private (10/8, entire 172.16..=31/12 range, 192.168/16), CGNAT (100.64/10),
    //    IPv6 ULA (fc00::/7), and IPv4-mapped IPv6 equivalents.
    let mut private_ips = vec![
        IpAddr::v4(10, 0, 0, 0),
        IpAddr::v4(10, 0, 0, 1),
        IpAddr::v4(10, 255, 255, 255),
        ipv4_mapped_v6(10, 0, 0, 1),
        IpAddr::v4(192, 168, 0, 0),
        IpAddr::v4(192, 168, 1, 1),
        IpAddr::v4(192, 168, 255, 255),
        ipv4_mapped_v6(192, 168, 1, 1),
        IpAddr::v4(100, 64, 0, 1),
        IpAddr::v4(100, 127, 255, 254),
        ipv4_mapped_v6(100, 64, 0, 1),
        IpAddr::v6([0xFC, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
        IpAddr::v6([0xFD, 0x12, 0x34, 0x56, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
    ];
    for second_octet in 16u8..=31u8 {
        private_ips.push(IpAddr::v4(172, second_octet, 0, 1));
        private_ips.push(ipv4_mapped_v6(172, second_octet, 255, 254));
    }
    for ip in private_ips {
        assert!(ip.is_private_or_internal(), "{ip:?} must classify as private/internal");
        assert!(ip.is_ssrf_blocked());
        assert_eq!(
            policy.check_egress("attacker.example", ip, OriginTrust::UntrustedWeb),
            Err(TransportError::SsrfPrivateIpBlocked(ip))
        );
    }

    // 4. Link-local (169.254.0.0/16, fe80::/10, and IPv4-mapped).
    let link_local_ips = [
        IpAddr::v4(169, 254, 0, 1),
        IpAddr::v4(169, 254, 10, 20),
        IpAddr::v4(169, 254, 255, 254),
        ipv4_mapped_v6(169, 254, 1, 1),
        IpAddr::v6([0xFE, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
        IpAddr::v6([0xFE, 0xBF, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF, 0xFF]),
    ];
    for ip in link_local_ips {
        assert!(ip.is_link_local(), "{ip:?} must classify as link-local");
        assert!(ip.is_ssrf_blocked());
        assert_eq!(
            policy.check_egress("attacker.example", ip, OriginTrust::UntrustedWeb),
            Err(TransportError::SsrfPrivateIpBlocked(ip))
        );
    }

    // 5. Cloud metadata endpoints (AWS/GCP/Azure/Alibaba + IPv4-mapped + AWS IPv6).
    let metadata_ips = [
        IpAddr::v4(169, 254, 169, 254),
        IpAddr::v4(100, 100, 100, 200),
        ipv4_mapped_v6(169, 254, 169, 254),
        ipv4_mapped_v6(100, 100, 100, 200),
        IpAddr::v6([0xFD, 0x00, 0x0E, 0xC2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x02, 0x54]),
    ];
    for ip in metadata_ips {
        assert!(ip.is_cloud_metadata(), "{ip:?} must classify as cloud metadata");
        assert!(ip.is_ssrf_blocked());
        assert_eq!(
            policy.check_egress("metadata.attacker.example", ip, OriginTrust::UntrustedWeb),
            Err(TransportError::SsrfMetadataBlocked(ip))
        );
    }

    // 6. Boundary public routable IPs MUST NOT be falsely blocked.
    let public_ips = [
        IpAddr::v4(1, 1, 1, 1),
        IpAddr::v4(8, 8, 8, 8),
        IpAddr::v4(93, 184, 216, 34),
        IpAddr::v4(172, 15, 255, 255),
        IpAddr::v4(172, 32, 0, 0),
        IpAddr::v4(100, 63, 255, 255),
        IpAddr::v4(100, 128, 0, 0),
        IpAddr::v6([0x26, 0x06, 0x47, 0x00, 0x47, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0x11, 0x11]),
    ];
    for ip in public_ips {
        assert!(!ip.is_ssrf_blocked(), "Public IP {ip:?} falsely blocked");
        assert_eq!(
            policy.check_egress("public.example", ip, OriginTrust::UntrustedWeb),
            Ok(())
        );
    }
}

#[test]
fn proof_kaleidoscope_ssrf_bridge_multi_record_and_metadata_override_refusal() {
    use kaleidoscope_transport::{
        AlpnProtocol, DnsProtocol, IpAddr, KaleidoscopeNetBridge, OriginKey, OriginTrust,
        TransportError, TransportQoSClass,
    };

    let mut bridge = KaleidoscopeNetBridge::default();
    let public_ip = IpAddr::v4(93, 184, 216, 34);
    let mapped_loopback = ipv4_mapped_v6(127, 0, 0, 1);
    let aws_metadata = IpAddr::v4(169, 254, 169, 254);
    let mapped_metadata = ipv4_mapped_v6(169, 254, 169, 254);

    // 1. Multi-record DNS rebinding: first IP is public, second is ::ffff:127.0.0.1.
    //    Bridge MUST validate ALL resolved IPs and refuse the stream with 0 connections opened.
    bridge.cache_dns_positive(
        "rebind.attacker.example",
        vec![public_ip, mapped_loopback],
        DnsProtocol::DoH,
        60_000,
        1_000,
    );
    let err = bridge.open_stream(
        OriginKey::https("rebind.attacker.example"),
        OriginTrust::UntrustedWeb,
        TransportQoSClass::InteractiveDocument,
        AlpnProtocol::Http3,
        1_001,
    );
    assert_eq!(err, Err(TransportError::SsrfPrivateIpBlocked(mapped_loopback)));
    assert_eq!(bridge.stats().ssrf_blocked, 1);
    assert_eq!(bridge.stats().connections_opened, 0);
    assert_eq!(bridge.stats().streams_opened, 0);

    // 2. Cloud metadata MUST remain blocked even under CollarAllowlisted + explicit allow_host/ip.
    bridge.egress_policy.allow_host("meta.internal.example");
    bridge.egress_policy.allow_ip(aws_metadata);
    bridge.egress_policy.allow_ip(mapped_metadata);
    bridge.cache_dns_positive(
        "meta.internal.example",
        vec![aws_metadata],
        DnsProtocol::DoQ,
        60_000,
        1_000,
    );
    assert_eq!(
        bridge.open_stream(
            OriginKey::https("meta.internal.example"),
            OriginTrust::CollarAllowlisted,
            TransportQoSClass::InteractiveDocument,
            AlpnProtocol::Http2,
            1_010,
        ),
        Err(TransportError::SsrfMetadataBlocked(aws_metadata))
    );
    assert_eq!(
        bridge.egress_policy.check_egress(
            "meta.internal.example",
            mapped_metadata,
            OriginTrust::CollarAllowlisted
        ),
        Err(TransportError::SsrfMetadataBlocked(mapped_metadata))
    );

    // 3. Explicit Collar allowlisting DOES allow legitimate LAN host without leaking other LAN IPs.
    let lan_ip = IpAddr::v4(192, 168, 1, 50);
    let other_lan_ip = IpAddr::v4(192, 168, 1, 99);
    bridge.egress_policy.allow_host("nas.local");
    bridge.cache_dns_positive("nas.local", vec![lan_ip], DnsProtocol::DoH, 60_000, 1_000);
    bridge.cache_dns_positive(
        "untrusted-lan.example",
        vec![other_lan_ip],
        DnsProtocol::DoH,
        60_000,
        1_000,
    );

    let ok_sid = bridge
        .open_stream(
            OriginKey::https("nas.local"),
            OriginTrust::UntrustedWeb,
            TransportQoSClass::InteractiveDocument,
            AlpnProtocol::Http2,
            1_020,
        )
        .expect("allowlisted LAN host should succeed");
    assert!(ok_sid > 0);

    assert_eq!(
        bridge.open_stream(
            OriginKey::https("untrusted-lan.example"),
            OriginTrust::UntrustedWeb,
            TransportQoSClass::InteractiveDocument,
            AlpnProtocol::Http2,
            1_021,
        ),
        Err(TransportError::SsrfPrivateIpBlocked(other_lan_ip))
    );
}

#[test]
fn proof_kaleidoscope_qos_flow_control_and_pool_cap_invariants() {
    use kaleidoscope_transport::{
        AlpnProtocol, BridgeQoSScheduler, DnsProtocol, IpAddr, KaleidoscopeNetBridge, OriginKey,
        OriginTrust, ScheduledFrame, SocketStream, TransportError, TransportQoSClass,
        MAX_FLOW_CONTROL_WINDOW,
    };

    // 1. SocketStream bounded send/recv flow-control window invariants.
    let mut stream = SocketStream::new(
        1,
        1,
        OriginKey::https("stream.example"),
        TransportQoSClass::Media4K60,
        1024,
    );
    assert_eq!(stream.reserve_send(1024).unwrap(), 1024);
    assert_eq!(stream.send_window, 0);
    assert_eq!(
        stream.reserve_send(1),
        Err(TransportError::FlowControlBackpressure {
            stream_id: 1,
            conn_id: 1,
        })
    );
    assert_eq!(
        stream.apply_send_window_update(0),
        Err(TransportError::InvalidWindowUpdate)
    );
    assert_eq!(
        stream.apply_send_window_update(MAX_FLOW_CONTROL_WINDOW),
        Ok(MAX_FLOW_CONTROL_WINDOW)
    );
    assert_eq!(
        stream.apply_send_window_update(1),
        Err(TransportError::FlowControlWindowOverflow)
    );
    assert_eq!(
        stream.deliver_recv(&vec![0xAAu8; 1025]),
        Err(TransportError::RecvWindowExceeded {
            stream_id: 1,
            available: 1024,
            incoming: 1025,
        })
    );
    assert_eq!(stream.deliver_recv(&[0x55u8; 512]).unwrap(), 512);
    let (data, inc) = stream.consume_recv(512);
    assert_eq!(data.len(), 512);
    assert_eq!(inc, 512);
    assert_eq!(stream.recv_window, 1024);

    // 2. Strict priority for InteractiveDocument ahead of BackgroundFetch.
    let mut sched = BridgeQoSScheduler::new();
    for i in 0..5u64 {
        sched.enqueue(ScheduledFrame {
            stream_id: 100 + i,
            conn_id: 1,
            qos_class: TransportQoSClass::BackgroundFetch,
            payload: vec![0u8; 512],
            enqueued_at_us: 1_000,
        });
    }
    sched.enqueue(ScheduledFrame {
        stream_id: 1,
        conn_id: 1,
        qos_class: TransportQoSClass::InteractiveDocument,
        payload: vec![1u8; 256],
        enqueued_at_us: 2_000,
    });
    let first = sched.dequeue(2_500).unwrap();
    assert_eq!(first.qos_class, TransportQoSClass::InteractiveDocument);
    assert_eq!(first.stream_id, 1);

    // 3. Per-origin connection ceiling enforced for non-multiplexed HTTP/1.1 connections.
    let mut bridge = KaleidoscopeNetBridge::new(2, 65_535);
    bridge.cache_dns_positive(
        "cap.example",
        vec![IpAddr::v4(93, 184, 216, 34)],
        DnsProtocol::DoH,
        60_000,
        1_000,
    );
    bridge
        .open_stream(
            OriginKey::https("cap.example"),
            OriginTrust::UntrustedWeb,
            TransportQoSClass::Subresource,
            AlpnProtocol::Http11,
            1_001,
        )
        .unwrap();
    bridge
        .open_stream(
            OriginKey::https("cap.example"),
            OriginTrust::UntrustedWeb,
            TransportQoSClass::Subresource,
            AlpnProtocol::Http11,
            1_002,
        )
        .unwrap();
    assert_eq!(
        bridge.open_stream(
            OriginKey::https("cap.example"),
            OriginTrust::UntrustedWeb,
            TransportQoSClass::Subresource,
            AlpnProtocol::Http11,
            1_003,
        ),
        Err(TransportError::MaxConnsPerOriginReached {
            host: "cap.example".to_string(),
            limit: 2,
        })
    );
}

// ============================================================================
// Proof Group 4: WebGPU Surface Bridge (`servers/sexdisplay/src/webgpu_surface_bridge.rs`)
// ============================================================================

fn make_swapchain_config(
    client_id: u32,
) -> (
    webgpu_surface_bridge::SwapchainSurfaceConfig,
    u64,
) {
    use webgpu_surface_bridge::{
        SurfaceFormat, SurfaceProducerKind, SwapchainSurfaceConfig, VrrTargetRate,
    };

    let width = 1920;
    let height = 1080;
    let stride = SurfaceFormat::Bgra8UnormSrgb
        .min_aligned_stride_bytes(width)
        .unwrap();
    let req = SurfaceFormat::Bgra8UnormSrgb
        .required_buffer_bytes(height, stride)
        .unwrap();
    let cfg = SwapchainSurfaceConfig {
        client_id,
        producer: SurfaceProducerKind::WebGpu,
        width,
        height,
        stride_bytes: stride,
        format: SurfaceFormat::Bgra8UnormSrgb,
        vrr_target: VrrTargetRate::Hz240,
        hdr10: None,
    };
    (cfg, req)
}

fn make_triple_backings(
    size_bytes: u64,
    base_fd: u64,
) -> [webgpu_surface_bridge::BufferBacking; webgpu_surface_bridge::TRIPLE_BUFFER_SLOTS] {
    use webgpu_surface_bridge::BufferBacking;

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

#[test]
fn proof_webgpu_triple_buffer_fence_monotonicity_invariant() {
    use webgpu_surface_bridge::{SlotState, SurfaceSwapchainRegistry, SwapchainError, SyncFence};

    let mut reg = SurfaceSwapchainRegistry::new();
    let (cfg, req) = make_swapchain_config(42);
    let sid = reg
        .create_surface(cfg, make_triple_backings(req, 1_000))
        .unwrap();

    // 1. Zero fence sequence is unconditionally invalid.
    let s0 = reg.acquire_back_buffer(sid).unwrap();
    assert_eq!(
        reg.present_with_fence(sid, s0, SyncFence::new(0, 4_167), &[], None),
        Err(SwapchainError::InvalidFenceSequence)
    );
    // Slot must still be Acquired and no fence recorded.
    assert_eq!(reg.get(sid).unwrap().slots()[s0].state, SlotState::Acquired);
    assert_eq!(reg.get(sid).unwrap().last_presented_fence(), None);

    // Accept initial fence (seq=1, ts=4_167).
    let mut last_seq = 1u64;
    let mut last_ts = 4_167u64;
    reg.present_with_fence(sid, s0, SyncFence::new(last_seq, last_ts), &[], None)
        .unwrap();

    // 2. Run 150 triple-buffer cycles, probing equal seq, regressed seq, and regressed
    //    timestamp on every single cycle before presenting the valid monotonic fence.
    for step in 2..=151u64 {
        let slot = reg.acquire_back_buffer(sid).unwrap();
        let next_ts = last_ts + 4_167;

        // Equal fence seq MUST fail.
        assert_eq!(
            reg.present_with_fence(sid, slot, SyncFence::new(last_seq, next_ts), &[], None),
            Err(SwapchainError::NonMonotonicFence {
                attempted: last_seq,
                last_accepted: last_seq,
            })
        );
        // Regressed fence seq MUST fail.
        assert_eq!(
            reg.present_with_fence(sid, slot, SyncFence::new(last_seq - 1, next_ts), &[], None),
            if last_seq - 1 == 0 {
                Err(SwapchainError::InvalidFenceSequence)
            } else {
                Err(SwapchainError::NonMonotonicFence {
                    attempted: last_seq - 1,
                    last_accepted: last_seq,
                })
            }
        );
        // Regressed timestamp (even with strictly higher seq) MUST fail.
        assert_eq!(
            reg.present_with_fence(sid, slot, SyncFence::new(step, last_ts - 1), &[], None),
            Err(SwapchainError::NonMonotonicTimestamp {
                attempted_us: last_ts - 1,
                last_us: last_ts,
            })
        );

        // Failed presents must leave slot Acquired and fence/telemetry uncorrupted.
        assert_eq!(reg.get(sid).unwrap().slots()[slot].state, SlotState::Acquired);
        assert_eq!(
            reg.get(sid).unwrap().last_presented_fence(),
            Some(SyncFence::new(last_seq, last_ts))
        );

        // Valid strictly monotonic present succeeds.
        reg.present_with_fence(sid, slot, SyncFence::new(step, next_ts), &[], None)
            .unwrap();
        last_seq = step;
        last_ts = next_ts;

        // Retire front buffer to keep triple-buffer pipeline flowing.
        reg.retire_front_buffer(sid).unwrap();
    }

    assert_eq!(reg.get(sid).unwrap().vrr_telemetry().total_presents, 151);
    assert_eq!(
        reg.get(sid).unwrap().last_presented_fence(),
        Some(SyncFence::new(151, last_ts))
    );
}

#[test]
fn proof_webgpu_double_present_and_unacquired_slot_refusal() {
    use webgpu_surface_bridge::{
        BufferBacking, SlotState, SurfaceSwapchainRegistry, SwapchainError, SyncFence,
    };

    let mut reg = SurfaceSwapchainRegistry::new();
    let (cfg, req) = make_swapchain_config(77);

    // 1. Duplicate backing handles across slots MUST be rejected at creation.
    let dup_backings = [
        BufferBacking::Shm {
            handle_id: 55,
            offset_bytes: 0,
            size_bytes: req,
        },
        BufferBacking::Shm {
            handle_id: 55,
            offset_bytes: 0,
            size_bytes: req,
        },
        BufferBacking::Shm {
            handle_id: 56,
            offset_bytes: 0,
            size_bytes: req,
        },
    ];
    assert_eq!(
        reg.create_surface(cfg, dup_backings),
        Err(SwapchainError::DuplicateBufferBacking)
    );

    let sid = reg
        .create_surface(cfg, make_triple_backings(req, 2_000))
        .unwrap();

    // 2. Retiring before any present MUST fail.
    assert_eq!(
        reg.retire_front_buffer(sid),
        Err(SwapchainError::NoFrontBufferToRetire)
    );

    // 3. Presenting unacquired (Free) slots 0, 1, 2 and out-of-bounds slots MUST fail.
    for idx in 0..3 {
        assert_eq!(
            reg.present_with_fence(sid, idx, SyncFence::new(1, 10_000), &[], None),
            Err(SwapchainError::SlotNotAcquired(idx))
        );
    }
    for bad_idx in [3usize, 99, usize::MAX] {
        assert_eq!(
            reg.present_with_fence(sid, bad_idx, SyncFence::new(1, 10_000), &[], None),
            Err(SwapchainError::InvalidSlotIndex(bad_idx))
        );
    }

    // 4. Acquire all 3 slots; 4th acquire MUST fail with NoFreeBufferSlot.
    let s0 = reg.acquire_back_buffer(sid).unwrap();
    let s1 = reg.acquire_back_buffer(sid).unwrap();
    let s2 = reg.acquire_back_buffer(sid).unwrap();
    assert_eq!(
        reg.acquire_back_buffer(sid),
        Err(SwapchainError::NoFreeBufferSlot)
    );

    // 5. Present s0 (FrontScanout) and s1 (Presented); double-presenting either MUST fail.
    let r0 = reg
        .present_with_fence(sid, s0, SyncFence::new(1, 10_000), &[], None)
        .unwrap();
    assert!(r0.latched_as_front);
    assert_eq!(
        reg.present_with_fence(sid, s0, SyncFence::new(2, 14_167), &[], None),
        Err(SwapchainError::SlotAlreadyPresented(s0))
    );

    let r1 = reg
        .present_with_fence(sid, s1, SyncFence::new(2, 14_167), &[], None)
        .unwrap();
    assert!(!r1.latched_as_front);
    assert_eq!(
        reg.present_with_fence(sid, s1, SyncFence::new(3, 18_334), &[], None),
        Err(SwapchainError::SlotAlreadyPresented(s1))
    );

    // 6. Retire s0 (becomes Retired); presenting Retired slot without re-acquire MUST fail.
    let ret = reg.retire_front_buffer(sid).unwrap();
    assert_eq!(ret.retired_slot_index, s0);
    assert_eq!(ret.promoted_front_slot, Some(s1));
    assert_eq!(reg.get(sid).unwrap().slots()[s0].state, SlotState::Retired);
    assert_eq!(
        reg.present_with_fence(sid, s0, SyncFence::new(3, 18_334), &[], None),
        Err(SwapchainError::SlotAlreadyRetired(s0))
    );

    // Present s2 cleanly so all valid paths remain healthy.
    reg.present_with_fence(sid, s2, SyncFence::new(3, 18_334), &[], None)
        .unwrap();
}

#[test]
fn proof_webgpu_per_client_surface_quota_enforcement() {
    use webgpu_surface_bridge::{
        SurfaceSwapchainRegistry, SwapchainError, MAX_SURFACES_PER_CLIENT,
    };

    let mut reg = SurfaceSwapchainRegistry::new();
    let (cfg_a, req) = make_swapchain_config(1);
    let (cfg_b, _) = make_swapchain_config(2);

    // 1. Invalid surface creation (BufferTooSmall) MUST NOT consume client quota.
    assert_eq!(
        reg.create_surface(cfg_a, make_triple_backings(req - 1, 9_000)),
        Err(SwapchainError::BufferTooSmall)
    );
    assert_eq!(reg.client_surface_count(1), 0);

    // 2. Client 1 fills exact default quota (MAX_SURFACES_PER_CLIENT = 16).
    let mut client1_ids = Vec::new();
    for i in 0..MAX_SURFACES_PER_CLIENT {
        let sid = reg
            .create_surface(cfg_a, make_triple_backings(req, 10_000 + (i as u64) * 10))
            .unwrap();
        client1_ids.push(sid);
    }
    assert_eq!(reg.client_surface_count(1), MAX_SURFACES_PER_CLIENT);

    // 3. Surface #17 for Client 1 MUST be refused with ClientQuotaExceeded.
    assert_eq!(
        reg.create_surface(cfg_a, make_triple_backings(req, 20_000)),
        Err(SwapchainError::ClientQuotaExceeded {
            client_id: 1,
            limit: MAX_SURFACES_PER_CLIENT,
        })
    );

    // 4. Client 2 is completely isolated and can still allocate surfaces up to its own quota.
    let c2_sid = reg
        .create_surface(cfg_b, make_triple_backings(req, 30_000))
        .unwrap();
    assert_eq!(reg.client_surface_count(2), 1);
    assert_eq!(reg.total_surfaces(), MAX_SURFACES_PER_CLIENT + 1);

    // 5. Destroying one Client 1 surface frees exactly 1 quota slot (and no more).
    reg.destroy_surface(client1_ids.pop().unwrap()).unwrap();
    assert_eq!(reg.client_surface_count(1), MAX_SURFACES_PER_CLIENT - 1);
    let replacement = reg
        .create_surface(cfg_a, make_triple_backings(req, 40_000))
        .unwrap();
    assert!(replacement > c2_sid);
    assert_eq!(
        reg.create_surface(cfg_a, make_triple_backings(req, 40_010)),
        Err(SwapchainError::ClientQuotaExceeded {
            client_id: 1,
            limit: MAX_SURFACES_PER_CLIENT,
        })
    );
}

// ============================================================================
// Proof Group 5: Tether X9 WireGuard Tunnel (`apps/tether/src/x9_wireguard_tunnel.rs`)
// ============================================================================

fn make_connected_tunnel_pair(
    secret: [u8; 32],
) -> (
    x9_wireguard_tunnel::X9WireGuardTunnel,
    x9_wireguard_tunnel::X9WireGuardTunnel,
) {
    use x9_wireguard_tunnel::{TunnelConfig, TunnelEvent, TunnelRole, TunnelState, X9WireGuardTunnel};

    let init_cfg = TunnelConfig::new(TunnelRole::Initiator, 0x1111_0001, 0x2222_0002, secret);
    let resp_cfg = TunnelConfig::new(TunnelRole::Responder, 0x2222_0002, 0x1111_0001, secret);

    let mut init = X9WireGuardTunnel::new(init_cfg, 1_000);
    let mut resp = X9WireGuardTunnel::new(resp_cfg, 1_000);

    let hs_init = init.start_handshake(1_000).unwrap();
    let (hs_resp_opt, ev_resp) = resp.receive_wire(hs_init.as_bytes(), 1_005).unwrap();
    assert!(matches!(ev_resp, TunnelEvent::HandshakeEstablished { epoch: 1, .. }));
    let hs_resp = hs_resp_opt.expect("responder must emit HandshakeResp");
    let (none_pkt, ev_init) = init.receive_wire(hs_resp.as_bytes(), 1_010).unwrap();
    assert!(none_pkt.is_none());
    assert!(matches!(ev_init, TunnelEvent::HandshakeEstablished { epoch: 1, .. }));
    assert_eq!(init.state(), TunnelState::Connected);
    assert_eq!(resp.state(), TunnelState::Connected);
    (init, resp)
}

#[test]
fn proof_x9_wireguard_anti_replay_window_500_packets_duplicates_and_stale() {
    use x9_wireguard_tunnel::{AntiReplayWindow, TunnelChannel, TunnelError, TunnelEvent};

    // 1. Direct AntiReplayWindow mathematical model proof across 500 packets.
    let mut win = AntiReplayWindow::new();
    let mut seen = vec![false; 500];
    // Deliver in 16-packet reversed chunks (out-of-order within the 64-packet window).
    for chunk_start in (0..500usize).step_by(16) {
        let chunk_end = (chunk_start + 16).min(500);
        for seq in (chunk_start..chunk_end).rev() {
            assert!(win.check(seq as u64));
            assert!(win.record(seq as u64));
            seen[seq] = true;
            // Immediate duplicate must be rejected.
            assert!(!win.check(seq as u64));
            assert!(!win.record(seq as u64));
        }
    }
    assert_eq!(win.highest_counter(), Some(499));
    // Every single previously seen counter 0..500 MUST be rejected.
    for seq in 0..500u64 {
        assert!(!win.check(seq), "AntiReplayWindow accepted duplicate/stale seq {seq}");
        assert!(!win.record(seq));
    }
    // Jump ahead by 1000 so 500..=1435 become stale (unseen, behind 64-packet window).
    assert!(win.record(1_500));
    for stale in 500..=(1_500 - AntiReplayWindow::WINDOW_SIZE) {
        assert!(!win.check(stale), "Unseen stale seq {stale} must be rejected");
        assert!(!win.record(stale));
    }
    // Unseen counter inside the 64-packet window (1500 - 63 = 1437) MUST still be accepted once.
    assert!(win.record(1_437));
    assert!(!win.record(1_437));

    // 2. End-to-end live X9WireGuardTunnel 500-packet anti-replay + stale rejection proof.
    let (mut init, mut resp) = make_connected_tunnel_pair([0x59u8; 32]);
    let mut packets = Vec::with_capacity(500);
    for i in 0..500u32 {
        let payload = format!("wg-x9-packet-{i:04}").into_bytes();
        let frags = init
            .enqueue_message(TunnelChannel::RemoteAudio, &payload)
            .unwrap();
        assert_eq!(frags, 1);
        let pkt = init.pop_next_packet(2_000 + i as u64).unwrap().unwrap();
        packets.push((i, payload, pkt));
    }

    // Hold back packet #0..#9 to prove unseen stale packets behind the 64-packet window are rejected.
    let held_back: Vec<_> = packets[0..10].to_vec();
    let delivered_pool: Vec<_> = packets[10..500].to_vec();

    // Deliver packets 10..500 in 10-packet reversed bursts (valid out-of-order within window).
    let mut accepted = 0usize;
    for chunk in delivered_pool.chunks(10) {
        for (_i, expected_payload, pkt) in chunk.iter().rev() {
            let (reply, ev) = resp.receive_wire(pkt.as_bytes(), 3_000).unwrap();
            assert!(reply.is_none());
            match ev {
                TunnelEvent::Message { channel, payload, .. } => {
                    assert_eq!(channel, TunnelChannel::RemoteAudio);
                    assert_eq!(&payload, expected_payload);
                    accepted += 1;
                }
                other => panic!("Expected TunnelEvent::Message, got {other:?}"),
            }
        }
    }
    assert_eq!(accepted, 490);

    // Proof A: Replaying ALL 490 already-delivered packets MUST fail with ReplayRejected.
    let mut expected_rejects = 0u64;
    for (_i, _payload, pkt) in &delivered_pool {
        assert_eq!(
            resp.receive_wire(pkt.as_bytes(), 4_000),
            Err(TunnelError::ReplayRejected(pkt.counter))
        );
        expected_rejects += 1;
    }

    // Proof B: Delivering the 10 unseen stale packets (counter far behind highest - 63)
    // MUST ALSO fail with ReplayRejected.
    for (_i, _payload, pkt) in &held_back {
        assert_eq!(
            resp.receive_wire(pkt.as_bytes(), 4_100),
            Err(TunnelError::ReplayRejected(pkt.counter))
        );
        expected_rejects += 1;
    }

    assert_eq!(resp.metrics().replay_rejects, expected_rejects);
    assert_eq!(expected_rejects, 500);
}

#[test]
fn proof_x9_wireguard_single_bit_chacha20_hmac_tamper_refusal() {
    use x9_wireguard_tunnel::{
        TunnelChannel, TunnelError, TunnelEvent, AEAD_TAG_LEN, WG_OUTER_HEADER_LEN,
    };

    let (mut init, mut resp) = make_connected_tunnel_pair([0xA5u8; 32]);

    // Test exhaustive single-bit flips across all 4 channels + Keepalive.
    let channels = [
        TunnelChannel::RemoteAudio,
        TunnelChannel::RemoteWebGpu240Hz,
        TunnelChannel::TabTeleportSxtp,
        TunnelChannel::ContinuitySxcn,
    ];

    for (idx, &ch) in channels.iter().enumerate() {
        let msg = format!("channel-{idx}-authenticated-frame-payload").into_bytes();
        init.enqueue_message(ch, &msg).unwrap();
        let pkt = init.pop_next_packet(2_000 + idx as u64).unwrap().unwrap();
        let wire = pkt.as_bytes();
        assert!(wire.len() > WG_OUTER_HEADER_LEN + AEAD_TAG_LEN);

        // Exhaustive single-bit flip over EVERY byte of AAD header, ChaCha20 ciphertext, and HMAC tag.
        for byte_idx in 0..wire.len() {
            for bit in 0..8u8 {
                let mut tampered = wire.to_vec();
                tampered[byte_idx] ^= 1u8 << bit;
                let res = resp.receive_wire(&tampered, 2_500);
                assert!(
                    res.is_err(),
                    "X9WireGuardTunnel accepted single-bit tamper at ch={ch:?} byte={byte_idx} bit={bit}"
                );
                if byte_idx >= WG_OUTER_HEADER_LEN {
                    assert_eq!(
                        res,
                        Err(TunnelError::AuthenticationFailed),
                        "Ciphertext/tag bit flip at byte={byte_idx} bit={bit} must yield AuthenticationFailed"
                    );
                }
            }
        }

        // CRITICAL INVARIANT: Failed AEAD authentication MUST NOT pollute AntiReplayWindow!
        // The original untampered packet must still authenticate and deliver cleanly.
        let (_, ev) = resp
            .receive_wire(wire, 2_600)
            .expect("untampered packet must succeed after tampered rejections");
        match ev {
            TunnelEvent::Message {
                channel, payload, ..
            } => {
                assert_eq!(channel, ch);
                assert_eq!(payload, msg);
            }
            other => panic!("Expected Message event, got {other:?}"),
        }
    }

    // Keepalive packet single-bit tamper refusal + clean original delivery.
    let ka = init.build_keepalive(3_000).unwrap();
    let ka_wire = ka.as_bytes();
    for byte_idx in WG_OUTER_HEADER_LEN..ka_wire.len() {
        let mut tampered = ka_wire.to_vec();
        tampered[byte_idx] ^= 0x80;
        assert_eq!(
            resp.receive_wire(&tampered, 3_010),
            Err(TunnelError::AuthenticationFailed)
        );
    }
    let (_, ka_ev) = resp.receive_wire(ka_wire, 3_020).unwrap();
    assert!(matches!(ka_ev, TunnelEvent::KeepaliveReceived { .. }));
}

#[test]
fn proof_x9_wireguard_wrong_secret_epoch_isolation_and_mtu_priority() {
    use x9_wireguard_tunnel::{
        TunnelChannel, TunnelConfig, TunnelError, TunnelEvent, TunnelRole, X9WireGuardTunnel,
        TUNNEL_MTU,
    };

    let secret_a = [0x33u8; 32];
    let mut secret_b = secret_a;
    secret_b[31] ^= 0x01; // 1-bit difference in 256-bit shared secret

    // 1. 1-bit different shared secret MUST fail handshake & transport authentication.
    let mut init_a = X9WireGuardTunnel::new(
        TunnelConfig::new(TunnelRole::Initiator, 10, 20, secret_a),
        1_000,
    );
    let mut resp_b = X9WireGuardTunnel::new(
        TunnelConfig::new(TunnelRole::Responder, 20, 10, secret_b),
        1_000,
    );
    let hs = init_a.start_handshake(1_000).unwrap();
    assert_eq!(
        resp_b.receive_wire(hs.as_bytes(), 1_010),
        Err(TunnelError::AuthenticationFailed)
    );

    // 2. Cross-epoch isolation: epoch 1 transport packet MUST NOT decrypt on epoch 2 responder.
    init_a.mark_connected_for_epoch(1, 2_000);
    let mut resp_epoch2 = X9WireGuardTunnel::new(
        TunnelConfig::new(TunnelRole::Responder, 20, 10, secret_a),
        2_000,
    );
    resp_epoch2.mark_connected_for_epoch(2, 2_000);

    init_a
        .enqueue_message(TunnelChannel::TabTeleportSxtp, b"epoch-1-secret")
        .unwrap();
    let e1_pkt = init_a.pop_next_packet(2_010).unwrap().unwrap();
    assert_eq!(
        resp_epoch2.receive_wire(e1_pkt.as_bytes(), 2_020),
        Err(TunnelError::AuthenticationFailed)
    );

    // 3. Strict MTU <= 1280 bytes and strict channel priority preemption across multi-fragment load.
    let (mut init, mut resp) = make_connected_tunnel_pair(secret_a);
    let bulk_clipboard = vec![0xCDu8; 4_096]; // Multi-fragment SXCN payload
    let gpu_frame = vec![0x24u8; 256];
    let audio_frame = vec![0x48u8; 128];

    let sxcn_frags = init
        .enqueue_message(TunnelChannel::ContinuitySxcn, &bulk_clipboard)
        .unwrap();
    assert!(sxcn_frags >= 4);
    init.enqueue_message(TunnelChannel::RemoteWebGpu240Hz, &gpu_frame)
        .unwrap();
    init.enqueue_message(TunnelChannel::RemoteAudio, &audio_frame)
        .unwrap();

    let mut popped = Vec::new();
    while let Some(pkt) = init.pop_next_packet(5_000).unwrap() {
        assert!(
            pkt.as_bytes().len() <= TUNNEL_MTU,
            "Wire packet exceeded TUNNEL_MTU: {} > {}",
            pkt.as_bytes().len(),
            TUNNEL_MTU
        );
        popped.push(pkt);
    }

    // Strict priority order: RemoteAudio first, then RemoteWebGpu240Hz, then ContinuitySxcn fragments.
    assert_eq!(popped[0].channel, Some(TunnelChannel::RemoteAudio));
    assert_eq!(popped[1].channel, Some(TunnelChannel::RemoteWebGpu240Hz));
    for pkt in &popped[2..] {
        assert_eq!(pkt.channel, Some(TunnelChannel::ContinuitySxcn));
    }

    // Deliver all packets and verify intact reassembly of the 4 KiB SXCN payload.
    let mut got_clipboard = false;
    for pkt in popped {
        let (_, ev) = resp.receive_wire(pkt.as_bytes(), 5_100).unwrap();
        if let TunnelEvent::Message {
            channel: TunnelChannel::ContinuitySxcn,
            payload,
            ..
        } = ev
        {
            assert_eq!(payload, bulk_clipboard);
            got_clipboard = true;
        }
    }
    assert!(got_clipboard, "Multi-fragment SXCN payload failed to reassemble");
}
