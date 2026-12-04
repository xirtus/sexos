// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Wave 37 Patchwork A/B delta OTA feed and anti-rollback module
// ---------------------------------------------------------------------------
use patchwork::ota_delta_server::{
    sha256, BootOutcome, BootSlot, DeltaChunk, DeltaChunkPlan, ManifestSignature, OtaChannel,
    OtaError, OtaFeedClient, SignedOtaManifest, SlotHealthController, SlotState, TrustedOtaKey,
    DEFAULT_MAX_BOOT_ATTEMPTS,
};

const MAX_INPUT_LEN: usize = 8192;
const MAX_FUZZ_IMAGE_LEN: usize = 2048;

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
        let want = self.next_u8() as usize;
        let avail = self.data.len().saturating_sub(self.pos);
        let len = want.min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }
}

fn pick_channel(b: u8) -> OtaChannel {
    match b % 3 {
        0 => OtaChannel::Stable,
        1 => OtaChannel::Beta,
        _ => OtaChannel::Canary,
    }
}

fn other_channel(ch: OtaChannel) -> OtaChannel {
    match ch {
        OtaChannel::Stable => OtaChannel::Beta,
        OtaChannel::Beta => OtaChannel::Canary,
        OtaChannel::Canary => OtaChannel::Stable,
    }
}

fn make_key_material(c: &mut ByteCursor<'_>, salt: u8) -> [u8; 32] {
    let seed = c.next_u8();
    let mut mat = [0u8; 32];
    for (i, b) in mat.iter_mut().enumerate() {
        *b = seed
            .wrapping_mul(31)
            .wrapping_add(salt.wrapping_mul(17))
            .wrapping_add(i as u8);
    }
    mat
}

fn build_slot_images(c: &mut ByteCursor<'_>) -> (Vec<u8>, Vec<u8>, usize) {
    let base_len = (usize::from(c.next_u8()) % 256) + 64;
    let seed_a = c.next_u8();
    let mut slot_a = Vec::with_capacity(base_len);
    for i in 0..base_len {
        slot_a.push(((i as u32).wrapping_mul(29).wrapping_add(u32::from(seed_a)) & 0xFF) as u8);
    }

    let mut target = slot_a.clone();
    // Mutate a fuzzed window so the delta plan exercises both CopyFromSlotA and PatchDeltaBytes.
    let mut_off = usize::from(c.next_u8()) % target.len();
    let mut_len = (usize::from(c.next_u8()) % 48) + 1;
    let mut_end = mut_off.saturating_add(mut_len).min(target.len());
    let xor_mask = c.next_u8() | 1;
    for b in &mut target[mut_off..mut_end] {
        *b ^= xor_mask;
    }

    // Optionally append extra fuzzed tail bytes.
    let extra = c.next_bytes(64);
    target.extend_from_slice(extra);

    let chunk_size = (usize::from(c.next_u8()) % 96) + 16;
    (slot_a, target, chunk_size)
}

/// Mode 0: Strict anti-rollback epoch downgrade refusal & monotonic epoch latching.
fn fuzz_anti_rollback_epoch(c: &mut ByteCursor<'_>) {
    let channel = pick_channel(c.next_u8());
    let (slot_a, target, chunk_size) = build_slot_images(c);
    let initial_epoch = u64::from(c.next_u16().max(2));
    let k1_mat = make_key_material(c, 0x11);
    let k1 = TrustedOtaKey::active("rel-ota-primary", k1_mat, None);

    let mut client = OtaFeedClient::new(channel, initial_epoch, sha256(&slot_a))
        .with_max_image_bytes(MAX_FUZZ_IMAGE_LEN);
    client.add_trusted_key(k1).unwrap();

    let plan = DeltaChunkPlan::from_images(&slot_a, &target, chunk_size);

    // 1. Invariant: any manifest with security_epoch < current_epoch must be refused
    // even when validly signed by a trusted key.
    let delta_down = (u64::from(c.next_u8()) % initial_epoch).max(1);
    let downgrade_epoch = initial_epoch - delta_down;
    let mut m_downgrade =
        SignedOtaManifest::from_plan("2026.11.0-old", channel, downgrade_epoch, &plan);
    m_downgrade.sign_with("rel-ota-primary", &k1_mat);

    assert_eq!(
        client.verify_manifest(&m_downgrade),
        Err(OtaError::RollbackEpochRefused {
            current_epoch: initial_epoch,
            manifest_epoch: downgrade_epoch,
        }),
        "anti-rollback must refuse downgrade manifest epoch {downgrade_epoch} < {initial_epoch}"
    );
    assert_eq!(
        client.stage_hotswap_delta(&m_downgrade, &plan, &slot_a),
        Err(OtaError::RollbackEpochRefused {
            current_epoch: initial_epoch,
            manifest_epoch: downgrade_epoch,
        }),
        "stage_hotswap_delta must refuse downgrade epoch"
    );
    assert_eq!(client.health().active_slot(), BootSlot::SlotA);
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotB).state,
        SlotState::Unbootable
    );

    // 2. Wrong channel must be refused without touching SlotB.
    let wrong_ch = other_channel(channel);
    let upgrade_epoch = initial_epoch.saturating_add(u64::from(c.next_u8() % 32) + 1);
    let mut m_wrong_ch =
        SignedOtaManifest::from_plan("2026.12.4", wrong_ch, upgrade_epoch, &plan);
    m_wrong_ch.sign_with("rel-ota-primary", &k1_mat);
    assert_eq!(
        client.stage_hotswap_delta(&m_wrong_ch, &plan, &slot_a),
        Err(OtaError::ChannelMismatch {
            expected: channel,
            actual: wrong_ch,
        })
    );
    assert_eq!(client.health().active_slot(), BootSlot::SlotA);

    // 3. Valid upgrade stages into SlotB, promotes Healthy on clean boot, and latches epoch.
    let mut m_upgrade =
        SignedOtaManifest::from_plan("2026.12.4", channel, upgrade_epoch, &plan);
    m_upgrade.sign_with("rel-ota-primary", &k1_mat);
    let staged = client
        .stage_hotswap_delta(&m_upgrade, &plan, &slot_a)
        .expect("valid signed upgrade must stage into SlotB");
    assert_eq!(staged.target_slot, BootSlot::SlotB);
    assert_eq!(staged.image_bytes, target);
    assert_eq!(staged.image_sha256, sha256(&target));
    assert!(staged.reboot_required);

    let promoted = client
        .confirm_boot_health()
        .expect("clean boot health confirmation must promote SlotB");
    assert_eq!(
        promoted,
        BootOutcome::PromotedHealthy {
            slot: BootSlot::SlotB,
            security_epoch: upgrade_epoch,
        }
    );
    assert_eq!(client.current_epoch(), upgrade_epoch);

    // 4. After latching upgrade_epoch, rolling back to upgrade_epoch - 1 must be refused.
    let plan_back = DeltaChunkPlan::from_images(&target, &slot_a, chunk_size);
    let regress_epoch = upgrade_epoch - 1;
    let mut m_regress =
        SignedOtaManifest::from_plan("2026.12.3-regress", channel, regress_epoch, &plan_back);
    m_regress.sign_with("rel-ota-primary", &k1_mat);
    assert_eq!(
        client.stage_hotswap_delta(&m_regress, &plan_back, &target),
        Err(OtaError::RollbackEpochRefused {
            current_epoch: upgrade_epoch,
            manifest_epoch: regress_epoch,
        }),
        "post-promotion anti-rollback floor must refuse epoch {regress_epoch} < {upgrade_epoch}"
    );
    assert_eq!(client.health().active_slot(), BootSlot::SlotB);
}

/// Mode 1: Tampered manifest, signature, key status, and tampered delta chunk rejection.
fn fuzz_tampered_manifest_and_chunks(c: &mut ByteCursor<'_>) {
    let channel = pick_channel(c.next_u8());
    let (slot_a, target, chunk_size) = build_slot_images(c);
    let current_epoch = u64::from(c.next_u16().max(5));
    let next_epoch = current_epoch.saturating_add(u64::from(c.next_u8() % 16) + 1);

    let k1_mat = make_key_material(c, 0x21);
    let k2_mat = make_key_material(c, 0x22);
    let k_rev_mat = make_key_material(c, 0x23);
    let k_exp_mat = make_key_material(c, 0x24);

    let mut client = OtaFeedClient::new(channel, current_epoch, sha256(&slot_a))
        .with_signature_threshold(2)
        .unwrap()
        .with_max_image_bytes(MAX_FUZZ_IMAGE_LEN);
    client
        .add_trusted_key(TrustedOtaKey::active("quorum-1", k1_mat, None))
        .unwrap();
    client
        .add_trusted_key(TrustedOtaKey::active("quorum-2", k2_mat, None))
        .unwrap();
    client
        .add_trusted_key(TrustedOtaKey::active("quorum-revoked", k_rev_mat, None))
        .unwrap();
    client
        .add_trusted_key(TrustedOtaKey::active(
            "quorum-expired",
            k_exp_mat,
            Some(next_epoch),
        ))
        .unwrap();
    client.revoke_key("quorum-revoked").unwrap();

    let plan = DeltaChunkPlan::from_images(&slot_a, &target, chunk_size);

    // 1. Insufficient signatures (1 of 2 required).
    let mut m_one = SignedOtaManifest::from_plan("2026.12.5", channel, next_epoch, &plan);
    m_one.sign_with("quorum-1", &k1_mat);
    assert_eq!(
        client.verify_manifest(&m_one),
        Err(OtaError::InsufficientSignatures {
            required: 2,
            valid: 1,
        })
    );

    // 2. Duplicate signer must be rejected.
    let mut m_dup = m_one.clone();
    m_dup.sign_with("quorum-1", &k1_mat);
    assert_eq!(
        client.verify_manifest(&m_dup),
        Err(OtaError::DuplicateSigner {
            key_id: "quorum-1".to_string(),
        })
    );

    // 3. Revoked and expired keys must be rejected.
    let mut m_rev = m_one.clone();
    m_rev.sign_with("quorum-revoked", &k_rev_mat);
    assert_eq!(
        client.verify_manifest(&m_rev),
        Err(OtaError::KeyRevoked {
            key_id: "quorum-revoked".to_string(),
        })
    );
    let mut m_exp = m_one.clone();
    m_exp.sign_with("quorum-expired", &k_exp_mat);
    assert_eq!(
        client.verify_manifest(&m_exp),
        Err(OtaError::KeyExpired {
            key_id: "quorum-expired".to_string(),
        })
    );

    // 4. Valid 2-of-2 manifest, then tamper signature tag or signed manifest fields.
    let mut valid_manifest = m_one;
    valid_manifest.sign_with("quorum-2", &k2_mat);

    let mut m_bad_sig = valid_manifest.clone();
    let sig_idx = usize::from(c.next_u8()) % m_bad_sig.signatures.len();
    let byte_idx = usize::from(c.next_u8()) % 32;
    m_bad_sig.signatures[sig_idx].tag[byte_idx] ^= c.next_u8() | 1;
    assert!(
        matches!(
            client.stage_hotswap_delta(&m_bad_sig, &plan, &slot_a),
            Err(OtaError::InvalidSignature { .. })
        ),
        "tampered HMAC signature tag must be rejected"
    );

    let mut m_bad_field = valid_manifest.clone();
    match c.next_u8() % 4 {
        0 => m_bad_field.version.push('X'),
        1 => m_bad_field.target_image_size = m_bad_field.target_image_size.wrapping_add(1),
        2 => m_bad_field.target_image_sha256[usize::from(c.next_u8()) % 32] ^= c.next_u8() | 1,
        _ => m_bad_field.delta_plan_sha256[usize::from(c.next_u8()) % 32] ^= c.next_u8() | 1,
    }
    assert!(
        matches!(
            client.stage_hotswap_delta(&m_bad_field, &plan, &slot_a),
            Err(OtaError::InvalidSignature { .. })
        ),
        "tampered manifest field must fail signature verification"
    );

    // 5. Tamper a delta chunk payload without re-signing manifest -> PlanDigestMismatch.
    let mut tampered_plan = plan.clone();
    let mut mutated_patch = false;
    for chunk in &mut tampered_plan.chunks {
        if let DeltaChunk::PatchDeltaBytes { data, .. } = chunk {
            if !data.is_empty() {
                let idx = usize::from(c.next_u8()) % data.len();
                data[idx] ^= c.next_u8() | 1;
                mutated_patch = true;
                break;
            }
        }
    }
    if mutated_patch {
        assert!(
            matches!(
                client.stage_hotswap_delta(&valid_manifest, &tampered_plan, &slot_a),
                Err(OtaError::PlanDigestMismatch { .. })
            ),
            "tampered delta chunk must fail PlanDigestMismatch against signed manifest"
        );

        // 6. Even if manifest is re-signed over the tampered plan, per-chunk SHA-256 catches it.
        let mut m_bad_chunk =
            SignedOtaManifest::from_plan("2026.12.5", channel, next_epoch, &tampered_plan);
        m_bad_chunk.sign_with("quorum-1", &k1_mat);
        m_bad_chunk.sign_with("quorum-2", &k2_mat);
        assert!(
            matches!(
                client.stage_hotswap_delta(&m_bad_chunk, &tampered_plan, &slot_a),
                Err(OtaError::ChunkHashMismatch { .. })
            ),
            "tampered delta chunk with stale chunk_sha256 must fail ChunkHashMismatch"
        );
    }

    // 7. Corrupted final target_image_sha256 must fail TargetHashMismatch.
    let mut bad_target_plan = plan.clone();
    bad_target_plan.target_image_sha256[usize::from(c.next_u8()) % 32] ^= c.next_u8() | 1;
    let mut m_bad_target =
        SignedOtaManifest::from_plan("2026.12.5", channel, next_epoch, &bad_target_plan);
    m_bad_target.sign_with("quorum-1", &k1_mat);
    m_bad_target.sign_with("quorum-2", &k2_mat);
    assert!(
        matches!(
            client.stage_hotswap_delta(&m_bad_target, &bad_target_plan, &slot_a),
            Err(OtaError::TargetHashMismatch { .. })
        ),
        "mismatched final target SHA-256 must fail TargetHashMismatch"
    );

    // 8. Tampered active_slot_image must fail SourceHashMismatch.
    let mut bad_source = slot_a.clone();
    bad_source[0] ^= 0xFF;
    assert!(
        matches!(
            client.stage_hotswap_delta(&valid_manifest, &plan, &bad_source),
            Err(OtaError::SourceHashMismatch { .. })
        ),
        "wrong active slot image must fail SourceHashMismatch"
    );

    // Security invariant: none of the rejected attacks ever marked SlotB bootable!
    assert_eq!(client.health().active_slot(), BootSlot::SlotA);
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotB).state,
        SlotState::Unbootable
    );
}

/// Mode 2: 3-failure automatic rollback to Healthy SlotA.
fn fuzz_three_failure_auto_rollback(c: &mut ByteCursor<'_>) {
    let channel = pick_channel(c.next_u8());
    let (slot_a, target, chunk_size) = build_slot_images(c);
    let initial_epoch = u64::from(c.next_u16().max(1));
    let upgrade_epoch = initial_epoch.saturating_add(u64::from(c.next_u8() % 20) + 1);
    let key_mat = make_key_material(c, 0x31);

    let mut client = OtaFeedClient::new(channel, initial_epoch, sha256(&slot_a))
        .with_max_image_bytes(MAX_FUZZ_IMAGE_LEN);
    client
        .add_trusted_key(TrustedOtaKey::active("rel-rollback", key_mat, None))
        .unwrap();

    assert_eq!(
        client.health().max_boot_attempts(),
        DEFAULT_MAX_BOOT_ATTEMPTS
    );
    assert_eq!(DEFAULT_MAX_BOOT_ATTEMPTS, 3);

    let plan = DeltaChunkPlan::from_images(&slot_a, &target, chunk_size);
    let mut manifest =
        SignedOtaManifest::from_plan("2026.12.6-badboot", channel, upgrade_epoch, &plan);
    manifest.sign_with("rel-rollback", &key_mat);

    let staged = client
        .stage_hotswap_delta(&manifest, &plan, &slot_a)
        .expect("valid signed delta must stage into SlotB");
    assert_eq!(staged.target_slot, BootSlot::SlotB);
    assert_eq!(client.health().active_slot(), BootSlot::SlotB);
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotB).state,
        SlotState::StagedUnverified
    );

    // Boot failure 1 -> stays on SlotB.
    assert_eq!(
        client.record_boot_failure().unwrap(),
        BootOutcome::BootAttemptRecorded {
            slot: BootSlot::SlotB,
            attempts: 1,
            max_attempts: 3,
        }
    );
    assert_eq!(client.health().active_slot(), BootSlot::SlotB);

    // Boot failure 2 -> stays on SlotB.
    assert_eq!(
        client.record_boot_failure().unwrap(),
        BootOutcome::BootAttemptRecorded {
            slot: BootSlot::SlotB,
            attempts: 2,
            max_attempts: 3,
        }
    );
    assert_eq!(client.health().active_slot(), BootSlot::SlotB);

    // Boot failure 3 -> automatic rollback to Healthy SlotA!
    assert_eq!(
        client.record_boot_failure().unwrap(),
        BootOutcome::RolledBack {
            failed_slot: BootSlot::SlotB,
            fallback_slot: BootSlot::SlotA,
            fallback_epoch: initial_epoch,
        },
        "3rd consecutive failed boot on unverified SlotB must roll back to SlotA"
    );
    assert_eq!(client.health().active_slot(), BootSlot::SlotA);
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotA).state,
        SlotState::Healthy
    );
    assert_eq!(
        client.health().slot_meta(BootSlot::SlotB).state,
        SlotState::Unbootable
    );
    // Epoch watermark must stay at SlotA's healthy epoch because SlotB never confirmed health.
    assert_eq!(client.current_epoch(), initial_epoch);
}

/// Mode 3: Arbitrary fuzzed DeltaChunkPlan & SlotHealthController state transitions.
fn fuzz_arbitrary_delta_plan_and_slots(c: &mut ByteCursor<'_>) {
    let slot_a = c.next_bytes(256).to_vec();
    let max_bytes = (usize::from(c.next_u16()) % MAX_FUZZ_IMAGE_LEN).max(16);

    let chunk_count = usize::from(c.next_u8() % 12);
    let mut chunks = Vec::with_capacity(chunk_count);
    for _ in 0..chunk_count {
        if c.next_bool() {
            let src_offset = if c.next_bool() {
                u64::from(c.next_u16())
            } else {
                c.next_u64()
            };
            let len = if c.next_bool() {
                u64::from(c.next_u16())
            } else {
                c.next_u64()
            };
            chunks.push(DeltaChunk::CopyFromSlotA { src_offset, len });
        } else {
            let data = c.next_bytes(96).to_vec();
            if c.next_bool() {
                chunks.push(DeltaChunk::patch_bytes(data));
            } else {
                let mut bogus_hash = sha256(&data);
                bogus_hash[usize::from(c.next_u8()) % 32] ^= c.next_u8() | 1;
                chunks.push(DeltaChunk::PatchDeltaBytes {
                    data,
                    chunk_sha256: bogus_hash,
                });
            }
        }
    }

    let source_hash = if c.next_bool() {
        sha256(&slot_a)
    } else {
        make_key_material(c, 0x41)
    };
    let target_hash = make_key_material(c, 0x42);
    let target_size = if c.next_bool() {
        u64::from(c.next_u16())
    } else {
        c.next_u64()
    };

    let plan = DeltaChunkPlan {
        source_image_sha256: source_hash,
        target_image_sha256: target_hash,
        target_image_size: target_size,
        chunks,
    };
    let _ = plan.canonical_digest();

    if let Ok(reconstructed) = plan.apply_to_standby(&slot_a, max_bytes) {
        assert!(reconstructed.len() <= max_bytes);
        assert_eq!(reconstructed.len() as u64, plan.target_image_size);
        assert_eq!(sha256(&reconstructed), plan.target_image_sha256);
    }

    // Exercise SlotHealthController transitions with fuzzed max_attempts and epochs.
    let init_epoch = u64::from(c.next_u8()) + 1;
    let max_attempts = (c.next_u8() % 5) + 1;
    let mut ctrl =
        SlotHealthController::new(init_epoch, sha256(&slot_a)).with_max_boot_attempts(max_attempts);
    let steps = usize::from(c.next_u8() % 16) + 2;
    for _ in 0..steps {
        let floor_before = ctrl.highest_healthy_epoch();
        match c.next_u8() % 4 {
            0 => {
                let candidate_epoch = u64::from(c.next_u16());
                let active = ctrl.active_slot();
                let active_healthy = ctrl.slot_meta(active).state == SlotState::Healthy;
                let res = ctrl.mark_standby_bootable(candidate_epoch, target_hash);
                if !active_healthy {
                    assert_eq!(res, Err(OtaError::ActiveSlotUnconfirmed { slot: active }));
                } else if candidate_epoch < floor_before {
                    assert_eq!(
                        res,
                        Err(OtaError::RollbackEpochRefused {
                            current_epoch: floor_before,
                            manifest_epoch: candidate_epoch,
                        })
                    );
                } else {
                    assert!(res.is_ok());
                }
            }
            1 | 2 => {
                let _ = ctrl.record_boot_failure();
            }
            _ => {
                let _ = ctrl.confirm_userspace_health();
            }
        }
        assert!(
            ctrl.highest_healthy_epoch() >= floor_before,
            "highest healthy security epoch must never decrease"
        );
    }

    // Exercise ManifestSignature equality / unknown key path.
    let mut m = SignedOtaManifest::from_plan("0.0.0-fuzz", OtaChannel::Stable, init_epoch, &plan);
    m.signatures.push(ManifestSignature {
        key_id: "unknown-key".to_string(),
        tag: target_hash,
    });
    let client = OtaFeedClient::new(OtaChannel::Stable, init_epoch, sha256(&slot_a));
    assert_eq!(
        client.verify_manifest(&m),
        Err(OtaError::UnknownKey {
            key_id: "unknown-key".to_string(),
        })
    );
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let mut cursor = ByteCursor::new(&data[1..]);

    match mode % 5 {
        0 => fuzz_anti_rollback_epoch(&mut cursor),
        1 => fuzz_tampered_manifest_and_chunks(&mut cursor),
        2 => fuzz_three_failure_auto_rollback(&mut cursor),
        3 => fuzz_arbitrary_delta_plan_and_slots(&mut cursor),
        _ => {
            fuzz_anti_rollback_epoch(&mut cursor);
            fuzz_tampered_manifest_and_chunks(&mut cursor);
            fuzz_three_failure_auto_rollback(&mut cursor);
            fuzz_arbitrary_delta_plan_and_slots(&mut cursor);
        }
    }
});
