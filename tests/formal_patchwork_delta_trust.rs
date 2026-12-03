// SPDX-License-Identifier: GPL-3.0-only
//! Formal verification proofs for Patchwork OTA delta hotswap, trust-store M-of-N
//! anti-rollback enforcement, and deterministic SemVer graft dependency resolution.
//!
//! Host-runnable standalone proof suite:
//!   rustc --edition=2021 --test tests/formal_patchwork_delta_trust.rs -o /tmp/t_formal_ota && /tmp/t_formal_ota

#[path = "../apps/store/src/delta_patch.rs"]
mod delta_patch;

#[path = "../apps/store/src/sig_verify.rs"]
mod sig_verify;

#[path = "../apps/store/src/graft_resolver.rs"]
mod graft_resolver;

use delta_patch::{
    apply_delta, apply_delta_bounded, apply_delta_bytes, compute_delta, sha256, DeltaError,
    DeltaOp, DeltaPatch, DELTA_HEADER_BYTES,
};
use graft_resolver::{
    Dependency, GraftPlanner, GraftStep, PackageSpec, ResolveError, RollbackStep, SemVer,
    VersionReq,
};
use sig_verify::{
    compute_signature_tag, KeyStatus, ManifestSignature, PackageManifest, ReleaseKey,
    SignedManifest, TrustStore, VerifyError,
};
use std::collections::BTreeMap;

/// Deterministic SplitMix64 PRNG for reproducible randomized property proofs.
struct Prng(u64);

impl Prng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound == 0 {
            return 0;
        }
        (self.next_u64() as usize) % bound
    }

    fn fill_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let word = self.next_u64().to_le_bytes();
            let take = (len - out.len()).min(8);
            out.extend_from_slice(&word[..take]);
        }
        out
    }
}

// ============================================================================
// 1. DeltaPatch Cryptographic Integrity Proofs
// ============================================================================

#[test]
fn proof_delta_100_randomized_pairs_bit_exact_roundtrip() {
    let mut rng = Prng::new(0x5853_4450_2026_1202);

    // 100 diverse (source, target) binary pairs spanning:
    // empty, identical, disjoint, insertions, deletions, in-place edits,
    // block rearrangements, and small (< MIN_COPY_LEN) buffers.
    for case in 0..100usize {
        let (source, target): (Vec<u8>, Vec<u8>) = match case {
            // Edge cases: empty/empty, empty->non-empty, non-empty->empty, identical, tiny
            0 => (Vec::new(), Vec::new()),
            1 => (Vec::new(), rng.fill_bytes(128)),
            2 => (rng.fill_bytes(128), Vec::new()),
            3 => {
                let s = rng.fill_bytes(512);
                (s.clone(), s)
            }
            4 => (rng.fill_bytes(3), rng.fill_bytes(5)),
            5 => (rng.fill_bytes(7), rng.fill_bytes(256)),
            6 => (rng.fill_bytes(256), rng.fill_bytes(7)),
            7 => (vec![0xAA; 1024], vec![0xAA; 1024]),
            // Disjoint random binaries
            8..=19 => {
                let slen = 1 + rng.next_usize(2048);
                let tlen = 1 + rng.next_usize(2048);
                (rng.fill_bytes(slen), rng.fill_bytes(tlen))
            }
            // In-place edits (small byte deltas to exercise DeltaOp::Add + Copy)
            20..=39 => {
                let len = 32 + rng.next_usize(2048);
                let src = rng.fill_bytes(len);
                let mut tgt = src.clone();
                let edits = 1 + rng.next_usize(24);
                for _ in 0..edits {
                    let pos = rng.next_usize(len);
                    let delta = ((rng.next_u64() % 15) + 1) as u8;
                    tgt[pos] = tgt[pos].wrapping_add(delta);
                }
                (src, tgt)
            }
            // Pure insertions at head, middle, and tail
            40..=59 => {
                let len = 32 + rng.next_usize(1536);
                let src = rng.fill_bytes(len);
                let mut tgt = src.clone();
                let chunks = 1 + rng.next_usize(6);
                for _ in 0..chunks {
                    let pos = rng.next_usize(tgt.len() + 1);
                    let ins_len = 1 + rng.next_usize(96);
                    let ins = rng.fill_bytes(ins_len);
                    tgt.splice(pos..pos, ins);
                }
                (src, tgt)
            }
            // Pure deletions from head, middle, and tail
            60..=79 => {
                let len = 64 + rng.next_usize(1536);
                let src = rng.fill_bytes(len);
                let mut tgt = src.clone();
                let cuts = 1 + rng.next_usize(6);
                for _ in 0..cuts {
                    if tgt.is_empty() {
                        break;
                    }
                    let start = rng.next_usize(tgt.len());
                    let max_del = (tgt.len() - start).min(128);
                    let del_len = 1 + rng.next_usize(max_del);
                    tgt.drain(start..start + del_len);
                }
                (src, tgt)
            }
            // Combined mutations: block shuffles + insertions + deletions + in-place edits
            _ => {
                let len = 64 + rng.next_usize(2048);
                let src = rng.fill_bytes(len);
                let mut tgt = Vec::new();
                let pieces = 2 + rng.next_usize(10);
                for _ in 0..pieces {
                    match rng.next_usize(3) {
                        0 => {
                            let start = rng.next_usize(src.len());
                            let take = 1 + rng.next_usize((src.len() - start).min(256));
                            tgt.extend_from_slice(&src[start..start + take]);
                        }
                        1 => {
                            let ins_len = 1 + rng.next_usize(64);
                            tgt.extend_from_slice(&rng.fill_bytes(ins_len));
                        }
                        _ => {
                            let start = rng.next_usize(src.len());
                            let take = 1 + rng.next_usize((src.len() - start).min(48));
                            for &b in &src[start..start + take] {
                                tgt.push(b.wrapping_add(1));
                            }
                        }
                    }
                }
                (src, tgt)
            }
        };

        let patch = compute_delta(&source, &target);

        // In-memory apply_delta bit-exact proof.
        let reconstructed = apply_delta(&source, &patch)
            .unwrap_or_else(|e| panic!("case {} apply_delta failed: {}", case, e));
        assert_eq!(
            reconstructed, target,
            "case {}: apply_delta output diverged from target",
            case
        );

        // Wire-format encode -> decode -> apply_delta_bytes bit-exact proof.
        let encoded = patch.encode();
        let decoded = DeltaPatch::decode(&encoded)
            .unwrap_or_else(|e| panic!("case {} decode failed: {}", case, e));
        assert_eq!(decoded, patch, "case {}: wire round-trip mismatch", case);

        let artifact = apply_delta_bytes(&source, &encoded, target.len().max(1))
            .unwrap_or_else(|e| panic!("case {} apply_delta_bytes failed: {}", case, e));
        assert_eq!(artifact.bytes, target, "case {}: artifact bytes mismatch", case);
        assert_eq!(artifact.source_sha256, sha256(&source));
        assert_eq!(artifact.target_sha256, sha256(&target));
        assert_eq!(artifact.encoded_patch_bytes, encoded.len());
    }
}

#[test]
fn proof_delta_any_single_bit_flip_in_source_is_rejected() {
    let mut rng = Prng::new(0xA11C_E001);
    let source = rng.fill_bytes(192);
    let mut target = source.clone();
    // Introduce in-place edits and an appended literal so Copy, Add, and Insert are exercised.
    target[40] = target[40].wrapping_add(3);
    target[41] = target[41].wrapping_sub(2);
    target.extend_from_slice(&rng.fill_bytes(29));

    let patch = compute_delta(&source, &target);
    let encoded = patch.encode();
    let expected_src_hash = sha256(&source);

    // Exhaustively flip EVERY SINGLE BIT of `source` (192 * 8 = 1,536 bit flips).
    for byte_idx in 0..source.len() {
        for bit in 0..8u8 {
            let mut corrupted_source = source.clone();
            corrupted_source[byte_idx] ^= 1u8 << bit;

            let err = apply_delta(&corrupted_source, &patch).expect_err(
                "1-bit flip in source must be rejected by apply_delta",
            );
            assert_eq!(
                err,
                DeltaError::SourceHashMismatch {
                    expected: expected_src_hash,
                    actual: sha256(&corrupted_source),
                },
                "unexpected error at source byte {} bit {}",
                byte_idx,
                bit
            );

            let wire_err = apply_delta_bytes(&corrupted_source, &encoded, target.len() + 64)
                .expect_err("1-bit flip in source must be rejected by apply_delta_bytes");
            assert!(matches!(wire_err, DeltaError::SourceHashMismatch { .. }));
        }
    }
}

#[test]
fn proof_delta_any_single_bit_flip_in_encoded_patch_is_rejected() {
    let mut rng = Prng::new(0xB0B0_FACE);
    let source = rng.fill_bytes(256);
    let mut target = Vec::new();
    // Region 1: exact copy from source[0..96]
    target.extend_from_slice(&source[0..96]);
    // Region 2: small in-place diff (exercises DeltaOp::Add)
    for &b in &source[96..112] {
        target.push(b.wrapping_add(5));
    }
    // Region 3: exact copy from source[112..200]
    target.extend_from_slice(&source[112..200]);
    // Region 4: fresh literal bytes (> 64 bytes so flush_pending emits DeltaOp::Insert)
    target.extend_from_slice(&rng.fill_bytes(72));

    let patch = compute_delta(&source, &target);
    let stats = patch.stats();
    assert!(stats.copy_ops > 0, "expected Copy op in test patch");
    assert!(stats.add_ops > 0, "expected Add op in test patch");
    assert!(stats.insert_ops > 0, "expected Insert op in test patch");

    let encoded = patch.encode();
    assert!(encoded.len() > DELTA_HEADER_BYTES);

    // Exhaustively flip EVERY SINGLE BIT in the entire encoded SXDP wire patch.
    for byte_idx in 0..encoded.len() {
        for bit in 0..8u8 {
            let mut corrupted = encoded.clone();
            corrupted[byte_idx] ^= 1u8 << bit;

            let res = apply_delta_bytes(&source, &corrupted, target.len() + 4096);
            assert!(
                res.is_err(),
                "1-bit flip at encoded patch byte {} bit {} was NOT rejected!",
                byte_idx,
                bit
            );
        }
    }
}

#[test]
fn proof_delta_max_output_bytes_enforcement() {
    let mut rng = Prng::new(0xD00D_F00D);
    let source = rng.fill_bytes(512);
    let mut target = source.clone();
    target.extend_from_slice(&rng.fill_bytes(256)); // target_size = 768

    let patch = compute_delta(&source, &target);
    let encoded = patch.encode();

    // Exact bound succeeds.
    assert_eq!(
        apply_delta_bounded(&source, &patch, target.len()).unwrap(),
        target
    );
    assert_eq!(
        apply_delta_bytes(&source, &encoded, target.len()).unwrap().bytes,
        target
    );

    // Off-by-one below target_size MUST fail with TargetSizeExceeded.
    assert_eq!(
        apply_delta_bounded(&source, &patch, target.len() - 1),
        Err(DeltaError::TargetSizeExceeded {
            max_allowed: target.len() - 1,
            requested: target.len() as u64,
        })
    );
    assert_eq!(
        apply_delta_bytes(&source, &encoded, target.len() - 1),
        Err(DeltaError::TargetSizeExceeded {
            max_allowed: target.len() - 1,
            requested: target.len() as u64,
        })
    );

    // Zero bound MUST fail.
    assert_eq!(
        apply_delta_bounded(&source, &patch, 0),
        Err(DeltaError::TargetSizeExceeded {
            max_allowed: 0,
            requested: target.len() as u64,
        })
    );

    // Malicious header claiming u64::MAX target_size MUST fail before allocation.
    let mut huge_patch = patch.clone();
    huge_patch.header.target_size = u64::MAX;
    assert_eq!(
        apply_delta_bounded(&source, &huge_patch, 1024 * 1024),
        Err(DeltaError::TargetSizeExceeded {
            max_allowed: 1024 * 1024,
            requested: u64::MAX,
        })
    );

    // Malicious op stream claiming small header.target_size but emitting excess bytes
    // via Copy / Add / Insert MUST fail with TargetSizeExceeded during execution.
    for extra_op in [
        DeltaOp::Copy { src_off: 0, len: 16 },
        DeltaOp::Add {
            src_off: 0,
            diff: vec![1u8; 16],
        },
        DeltaOp::Insert(vec![0xFF; 16]),
    ] {
        let mut bomb = compute_delta(&source, &source[..32]);
        bomb.ops.push(extra_op);
        let err = apply_delta_bounded(&source, &bomb, 32).expect_err("op overflow must fail");
        assert_eq!(
            err,
            DeltaError::TargetSizeExceeded {
                max_allowed: 32,
                requested: 48,
            }
        );
    }
}

// ============================================================================
// 2. TrustStore M-of-N & Anti-Rollback Impossibility Proofs
// ============================================================================

fn make_key(id: &str, seed: u8, expires: Option<u64>) -> ReleaseKey {
    let mut pk = [0u8; 32];
    for (i, b) in pk.iter_mut().enumerate() {
        *b = seed.wrapping_mul(31).wrapping_add(i as u8);
    }
    ReleaseKey::active(id, pk, 1, expires)
}

fn make_manifest(pkg: &str, ver: &str, epoch: u64) -> PackageManifest {
    PackageManifest {
        package: pkg.to_string(),
        version: ver.to_string(),
        security_epoch: epoch,
        artifact_sha256: sha256(format!("{}:{}:{}", pkg, ver, epoch).as_bytes()),
        artifact_size: 8192,
        delta_source_sha256: Some(sha256(b"prior-image")),
    }
}

fn sign_manifest(manifest: &PackageManifest, keys: &[&ReleaseKey]) -> SignedManifest {
    let digest = manifest.canonical_digest();
    let sigs = keys
        .iter()
        .map(|k| ManifestSignature {
            key_id: k.key_id.clone(),
            signature: compute_signature_tag(&k.key_id, &k.public_key, &digest),
        })
        .collect();
    SignedManifest::new(manifest.clone(), sigs)
}

#[test]
fn proof_trust_store_fewer_than_m_signatures_always_fail_exhaustive() {
    // Exhaustively test every subset of active keys across (M, N) in {(1,3), (2,3), (2,4), (3,5), (4,5)}.
    let configs: &[(usize, usize)] = &[(1, 3), (2, 3), (2, 4), (3, 5), (4, 5)];

    for &(m, n) in configs {
        let mut store = TrustStore::new(m, 10).expect("valid threshold");
        let keys: Vec<ReleaseKey> = (0..n)
            .map(|i| make_key(&format!("rel-key-{}", i), (i as u8) + 1, None))
            .collect();
        for k in &keys {
            store.add_key(k.clone()).unwrap();
        }

        let manifest = make_manifest("patchwork-core", "3.0.0", 15);
        let total_subsets = 1usize << n;

        for mask in 0..total_subsets {
            let subset: Vec<&ReleaseKey> = (0..n)
                .filter(|&i| (mask & (1 << i)) != 0)
                .map(|i| &keys[i])
                .collect();
            let k_count = subset.len();
            let signed = sign_manifest(&manifest, &subset);

            let res = store.verify_manifest(&signed, 15);
            if k_count < m {
                assert_eq!(
                    res,
                    Err(VerifyError::InsufficientApprovals {
                        required: m,
                        valid: k_count,
                    }),
                    "subset of {} keys must fail {}-of-{} threshold",
                    k_count,
                    m,
                    n
                );
                // Also verify staging leaves epoch untouched on failure.
                assert_eq!(
                    store.verify_and_stage_hotswap(&signed, 15),
                    Err(VerifyError::InsufficientApprovals {
                        required: m,
                        valid: k_count,
                    })
                );
                assert_eq!(store.package_epoch("patchwork-core"), None);
            } else {
                let receipt = res.unwrap_or_else(|e| {
                    panic!(
                        "subset of {} valid keys should pass {}-of-{} threshold, got: {}",
                        k_count, m, n, e
                    )
                });
                assert_eq!(receipt.approved_by.len(), k_count);
            }
        }
    }

    // Zero threshold is impossible to construct.
    assert_eq!(
        TrustStore::new(0, 1).unwrap_err(),
        VerifyError::InvalidThreshold { threshold: 0 }
    );
}

#[test]
fn proof_trust_store_duplicate_signer_never_counts_twice() {
    for m in 2..=4usize {
        let mut store = TrustStore::new(m, 5).unwrap();
        let keys: Vec<ReleaseKey> = (0..5)
            .map(|i| make_key(&format!("dup-key-{}", i), 0x20 + i as u8, None))
            .collect();
        for k in &keys {
            store.add_key(k.clone()).unwrap();
        }

        let manifest = make_manifest("sexfs-driver", "1.4.0", 20);

        // Same key repeated M times (or M + 1 times) MUST fail with DuplicateSigner.
        for repeat_count in [2, m, m + 1] {
            let repeated: Vec<&ReleaseKey> = vec![&keys[0]; repeat_count];
            let signed = sign_manifest(&manifest, &repeated);
            assert_eq!(
                store.verify_and_stage_hotswap(&signed, 20),
                Err(VerifyError::DuplicateSigner {
                    key_id: keys[0].key_id.clone(),
                })
            );
            assert_eq!(store.package_epoch("sexfs-driver"), None);
        }

        // (M - 1) distinct valid keys + 1 duplicate of the first key MUST fail with DuplicateSigner.
        let mut mixed: Vec<&ReleaseKey> = keys[..(m - 1)].iter().collect();
        mixed.push(&keys[0]);
        let signed_mixed = sign_manifest(&manifest, &mixed);
        assert_eq!(
            store.verify_and_stage_hotswap(&signed_mixed, 20),
            Err(VerifyError::DuplicateSigner {
                key_id: keys[0].key_id.clone(),
            })
        );
        assert_eq!(store.package_epoch("sexfs-driver"), None);

        // Even M distinct valid keys + 1 extra duplicate MUST fail with DuplicateSigner.
        let mut overfull: Vec<&ReleaseKey> = keys[..m].iter().collect();
        overfull.push(&keys[m - 1]);
        let signed_overfull = sign_manifest(&manifest, &overfull);
        assert_eq!(
            store.verify_and_stage_hotswap(&signed_overfull, 20),
            Err(VerifyError::DuplicateSigner {
                key_id: keys[m - 1].key_id.clone(),
            })
        );
        assert_eq!(store.package_epoch("sexfs-driver"), None);
    }
}

#[test]
fn proof_trust_store_revoked_and_expired_keys_never_contribute() {
    let mut store = TrustStore::new(2, 10).unwrap();
    let k_active_a = make_key("k-active-a", 0x01, None);
    let k_active_b = make_key("k-active-b", 0x02, None);
    let k_revoked = make_key("k-revoked", 0x03, None);
    let k_expired_manual = make_key("k-exp-manual", 0x04, None);
    let k_expired_epoch = make_key("k-exp-epoch", 0x05, Some(50));

    for k in [
        &k_active_a,
        &k_active_b,
        &k_revoked,
        &k_expired_manual,
        &k_expired_epoch,
    ] {
        store.add_key(k.clone()).unwrap();
    }

    store.revoke_key("k-revoked").unwrap();
    store.expire_key("k-exp-manual").unwrap();
    assert_eq!(store.get_key("k-revoked").unwrap().status, KeyStatus::Revoked);
    assert_eq!(
        store.get_key("k-exp-manual").unwrap().status,
        KeyStatus::Expired
    );

    let manifest = make_manifest("loom", "4.0.0", 50);

    // Revoked key paired with 1 active key (trying to reach M=2) MUST fail.
    let s1 = sign_manifest(&manifest, &[&k_active_a, &k_revoked]);
    assert_eq!(
        store.verify_and_stage_hotswap(&s1, 50),
        Err(VerifyError::KeyRevoked {
            key_id: "k-revoked".to_string(),
        })
    );

    // Revoked key even paired with 2 active keys MUST fail.
    let s2 = sign_manifest(&manifest, &[&k_active_a, &k_active_b, &k_revoked]);
    assert_eq!(
        store.verify_and_stage_hotswap(&s2, 50),
        Err(VerifyError::KeyRevoked {
            key_id: "k-revoked".to_string(),
        })
    );

    // Manually expired key paired with 1 active key MUST fail.
    let s3 = sign_manifest(&manifest, &[&k_active_a, &k_expired_manual]);
    assert_eq!(
        store.verify_and_stage_hotswap(&s3, 50),
        Err(VerifyError::KeyExpired {
            key_id: "k-exp-manual".to_string(),
        })
    );

    // Epoch-expired key: usable at epoch 49, rejected at epoch 50 and 51.
    let m49 = make_manifest("loom", "3.9.9", 49);
    let s49 = sign_manifest(&m49, &[&k_active_a, &k_expired_epoch]);
    assert!(store.verify_manifest(&s49, 49).is_ok());

    for expired_at in [50u64, 51, 100] {
        let s_exp = sign_manifest(&manifest, &[&k_active_a, &k_expired_epoch]);
        assert_eq!(
            store.verify_and_stage_hotswap(&s_exp, expired_at),
            Err(VerifyError::KeyExpired {
                key_id: "k-exp-epoch".to_string(),
            })
        );
    }

    // Key rotation: rotating k-active-a -> k-active-c (revoke_old=true) invalidates k-active-a.
    let k_active_c = make_key("k-active-c", 0x06, None);
    store
        .rotate_key("k-active-a", k_active_c.clone(), true)
        .unwrap();
    let s_old = sign_manifest(&manifest, &[&k_active_a, &k_active_b]);
    assert_eq!(
        store.verify_and_stage_hotswap(&s_old, 50),
        Err(VerifyError::KeyRevoked {
            key_id: "k-active-a".to_string(),
        })
    );

    // New active pair (k-active-b + k-active-c) succeeds.
    let s_new = sign_manifest(&manifest, &[&k_active_b, &k_active_c]);
    assert!(store.verify_manifest(&s_new, 50).is_ok());
    assert_eq!(store.package_epoch("loom"), None);

    // Any 1-bit flip in signature bytes MUST fail with InvalidSignature.
    let mut bad_sig = s_new.clone();
    bad_sig.signatures[0].signature[0] ^= 0x01;
    assert_eq!(
        store.verify_manifest(&bad_sig, 50),
        Err(VerifyError::InvalidSignature {
            key_id: k_active_b.key_id.clone(),
        })
    );

    // Any 1-bit flip in claimed_digest MUST fail with DigestMismatch.
    let mut bad_digest = s_new;
    bad_digest.claimed_digest[31] ^= 0x80;
    assert!(matches!(
        store.verify_manifest(&bad_digest, 50),
        Err(VerifyError::DigestMismatch { .. })
    ));
}

#[test]
fn proof_trust_store_anti_rollback_impossibility() {
    let global_floor = 25u64;
    let mut store = TrustStore::new(2, global_floor).unwrap();
    let k1 = make_key("rb-k1", 0x11, None);
    let k2 = make_key("rb-k2", 0x22, None);
    let k3 = make_key("rb-k3", 0x33, None);
    store.add_key(k1.clone()).unwrap();
    store.add_key(k2.clone()).unwrap();
    store.add_key(k3.clone()).unwrap();

    // 1. Every security_epoch < global_floor MUST fail with EpochRollback even with 3-of-3 valid sigs.
    for epoch in 0..global_floor {
        let m = make_manifest("collar", "1.0.0", epoch);
        let signed = sign_manifest(&m, &[&k1, &k2, &k3]);
        assert_eq!(
            store.verify_and_stage_hotswap(&signed, 100),
            Err(VerifyError::EpochRollback {
                package: "collar".to_string(),
                current_epoch: global_floor,
                manifest_epoch: epoch,
            })
        );
        assert_eq!(store.package_epoch("collar"), None);
    }

    // 2. Stage monotonic sequence: 25 -> 40 -> 75.
    for installed_epoch in [25u64, 40, 75] {
        let m = make_manifest("collar", &format!("1.0.{}", installed_epoch), installed_epoch);
        let signed = sign_manifest(&m, &[&k1, &k2]);
        let receipt = store
            .verify_and_stage_hotswap(&signed, 100)
            .expect("monotonic epoch advance must succeed");
        assert_eq!(receipt.security_epoch, installed_epoch);
        assert_eq!(store.package_epoch("collar"), Some(installed_epoch));

        // Exhaustively verify EVERY security_epoch < installed_epoch is rejected.
        for regressed in 0..installed_epoch {
            let old_m = make_manifest("collar", "0.0.1", regressed);
            let old_signed = sign_manifest(&old_m, &[&k1, &k2, &k3]);
            let expected_floor = if regressed < global_floor {
                global_floor
            } else {
                installed_epoch
            };
            assert_eq!(
                store.verify_and_stage_hotswap(&old_signed, 100),
                Err(VerifyError::EpochRollback {
                    package: "collar".to_string(),
                    current_epoch: expected_floor,
                    manifest_epoch: regressed,
                })
            );
            // Watermark must remain strictly at `installed_epoch`.
            assert_eq!(store.package_epoch("collar"), Some(installed_epoch));
        }
    }

    // Equal epoch (idempotent re-stage at 75) is allowed.
    let same = make_manifest("collar", "1.0.75-hotfix", 75);
    let same_signed = sign_manifest(&same, &[&k2, &k3]);
    let receipt = store.verify_and_stage_hotswap(&same_signed, 100).unwrap();
    assert_eq!(receipt.previous_epoch, Some(75));
    assert_eq!(receipt.security_epoch, 75);
}

#[test]
fn proof_trust_store_atomic_hotswap_staging_rollback_restores_prior_epoch() {
    let mut store = TrustStore::new(2, 10).unwrap();
    let k1 = make_key("hs-k1", 0x41, None);
    let k2 = make_key("hs-k2", 0x42, None);
    store.add_key(k1.clone()).unwrap();
    store.add_key(k2.clone()).unwrap();

    // Case A: First-time install (previous_epoch == None) -> stage -> rollback -> None restored.
    assert_eq!(store.package_epoch("spindle"), None);
    let m1 = make_manifest("spindle", "2.0.0", 30);
    let s1 = sign_manifest(&m1, &[&k1, &k2]);
    let r1 = store.verify_and_stage_hotswap(&s1, 30).unwrap();
    assert_eq!(r1.previous_epoch, None);
    assert_eq!(store.package_epoch("spindle"), Some(30));

    store.rollback_staged_hotswap(&r1);
    assert_eq!(
        store.package_epoch("spindle"),
        None,
        "rollback of initial install must clear package watermark"
    );

    // After rollback to None, staging at epoch 15 (>= global floor 10) must succeed cleanly.
    let m_base = make_manifest("spindle", "1.5.0", 15);
    let s_base = sign_manifest(&m_base, &[&k1, &k2]);
    let r_base = store.verify_and_stage_hotswap(&s_base, 30).unwrap();
    assert_eq!(r_base.previous_epoch, None);
    assert_eq!(store.package_epoch("spindle"), Some(15));

    // Stage an independent package ("voyeur") to verify multi-package isolation.
    let m_other = make_manifest("voyeur", "1.0.0", 22);
    let s_other = sign_manifest(&m_other, &[&k1, &k2]);
    store.verify_and_stage_hotswap(&s_other, 30).unwrap();
    assert_eq!(store.package_epoch("voyeur"), Some(22));

    // Case B: Upgrade (15 -> 45) -> rollback -> prior epoch 15 restored cleanly.
    let m_upg = make_manifest("spindle", "2.5.0", 45);
    let s_upg = sign_manifest(&m_upg, &[&k1, &k2]);
    let r_upg = store.verify_and_stage_hotswap(&s_upg, 45).unwrap();
    assert_eq!(r_upg.previous_epoch, Some(15));
    assert_eq!(r_upg.security_epoch, 45);
    assert_eq!(store.package_epoch("spindle"), Some(45));

    store.rollback_staged_hotswap(&r_upg);
    assert_eq!(
        store.package_epoch("spindle"),
        Some(15),
        "rollback of upgrade must restore exact prior epoch"
    );
    // Other package unaffected.
    assert_eq!(store.package_epoch("voyeur"), Some(22));

    // Anti-rollback at restored epoch 15 still blocks epoch 14, while allowing epoch 16.
    let m14 = make_manifest("spindle", "1.4.0", 14);
    assert_eq!(
        store.verify_and_stage_hotswap(&sign_manifest(&m14, &[&k1, &k2]), 45),
        Err(VerifyError::EpochRollback {
            package: "spindle".to_string(),
            current_epoch: 15,
            manifest_epoch: 14,
        })
    );
    let m16 = make_manifest("spindle", "1.6.0", 16);
    let r16 = store
        .verify_and_stage_hotswap(&sign_manifest(&m16, &[&k1, &k2]), 45)
        .unwrap();
    assert_eq!(r16.previous_epoch, Some(15));
    assert_eq!(store.package_epoch("spindle"), Some(16));
}

// ============================================================================
// 3. GraftResolver Determinism, Diamond Backtracking, Cycle & Conflict Proofs
// ============================================================================

fn req(s: &str) -> VersionReq {
    VersionReq::parse(s).expect("valid VersionReq")
}

fn ver(s: &str) -> SemVer {
    SemVer::parse(s).expect("valid SemVer")
}

fn pkg(name: &str, version: &str, deps: &[(&str, &str)]) -> PackageSpec {
    PackageSpec::new(
        name,
        ver(version),
        deps.iter().map(|(n, r)| Dependency::new(*n, req(r))).collect(),
    )
}

/// Generates all permutations of `items` using Heap's algorithm.
fn all_permutations<T: Clone>(items: &[T]) -> Vec<Vec<T>> {
    let mut out = Vec::new();
    let mut a = items.to_vec();
    let n = a.len();
    let mut c = vec![0usize; n];
    out.push(a.clone());
    let mut i = 0usize;
    while i < n {
        if c[i] < i {
            if i % 2 == 0 {
                a.swap(0, i);
            } else {
                a.swap(c[i], i);
            }
            out.push(a.clone());
            c[i] += 1;
            i = 0;
        } else {
            c[i] = 0;
            i += 1;
        }
    }
    out
}

#[test]
fn proof_graft_resolver_permutation_independent_diamond_determinism() {
    // Diamond graph requiring backtracking:
    //   app 1.0.0 -> left ^1.0.0, right ^1.0.0
    //   left 1.2.0 -> core ^2.0.0  (conflicts with right's core ^1.0.0, forces backtrack to left 1.1.0!)
    //   left 1.1.0 -> core ^1.2.0
    //   right 1.1.0 -> core >=1.0.0, <1.4.0
    //   core: 1.0.0, 1.2.0, 1.3.5, 1.4.0, 2.0.0
    // Unique highest compatible solution:
    //   core = 1.3.5, left = 1.1.0, right = 1.1.0, app = 1.0.0
    let base_specs: Vec<PackageSpec> = vec![
        pkg("app", "1.0.0", &[("left", "^1.0.0"), ("right", "^1.0.0")]),
        pkg("left", "1.2.0", &[("core", "^2.0.0")]),
        pkg("left", "1.1.0", &[("core", "^1.2.0")]),
        pkg("right", "1.1.0", &[("core", ">=1.0.0, <1.4.0")]),
        pkg("core", "1.0.0", &[]),
        pkg("core", "1.2.0", &[]),
        pkg("core", "1.3.5", &[]),
        pkg("core", "1.4.0", &[]),
        pkg("core", "2.0.0", &[]),
    ];

    // Group into 5 package-level insertion batches so we can exhaustively test all 5! = 120
    // catalog insertion permutations AND reverse dependency declaration orders.
    let groups: Vec<Vec<PackageSpec>> = vec![
        vec![base_specs[0].clone()],
        vec![base_specs[1].clone(), base_specs[2].clone()],
        vec![base_specs[3].clone()],
        vec![base_specs[4].clone(), base_specs[5].clone()],
        vec![
            base_specs[6].clone(),
            base_specs[7].clone(),
            base_specs[8].clone(),
        ],
    ];

    let expected_steps = vec![
        GraftStep::Graft {
            name: "core".to_string(),
            version: ver("1.3.5"),
        },
        GraftStep::Graft {
            name: "left".to_string(),
            version: ver("1.1.0"),
        },
        GraftStep::Graft {
            name: "right".to_string(),
            version: ver("1.1.0"),
        },
        GraftStep::Graft {
            name: "app".to_string(),
            version: ver("1.0.0"),
        },
    ];

    let perms = all_permutations(&groups);
    assert_eq!(perms.len(), 120);

    let mut reference_plan = None;
    for (p_idx, perm) in perms.iter().enumerate() {
        for reverse_deps in [false, true] {
            let mut planner = GraftPlanner::new();
            for batch in perm {
                let iter: Box<dyn Iterator<Item = &PackageSpec>> = if p_idx % 2 == 0 {
                    Box::new(batch.iter())
                } else {
                    Box::new(batch.iter().rev())
                };
                for spec in iter {
                    let mut s = spec.clone();
                    if reverse_deps {
                        s.dependencies.reverse();
                    }
                    planner.add_catalog_package(s);
                }
            }

            let plan = planner
                .plan_graft_one("app", req("^1.0.0"))
                .expect("diamond must resolve deterministically");
            assert_eq!(plan.steps, expected_steps);

            // Verify topological invariant: every dependency is grafted before its dependent.
            let pos: BTreeMap<&str, usize> = plan
                .steps
                .iter()
                .enumerate()
                .map(|(i, s)| (s.name(), i))
                .collect();
            assert!(pos["core"] < pos["left"]);
            assert!(pos["core"] < pos["right"]);
            assert!(pos["left"] < pos["app"]);
            assert!(pos["right"] < pos["app"]);

            if let Some(ref first) = reference_plan {
                assert_eq!(
                    &plan, first,
                    "plan diverged on permutation {} (reverse_deps={})",
                    p_idx, reverse_deps
                );
            } else {
                reference_plan = Some(plan);
            }
        }
    }

    // Also verify atomic transaction rollback on the resolved diamond plan when step 3 ("app") fails.
    let plan = reference_plan.unwrap();
    let mut applied: Vec<String> = Vec::new();
    let mut rolled: Vec<RollbackStep> = Vec::new();
    let tx_err = plan
        .execute(
            |step| {
                if step.name() == "app" {
                    Err("simulated disk full")
                } else {
                    applied.push(step.name().to_string());
                    Ok(())
                }
            },
            |rb| rolled.push(rb.clone()),
        )
        .expect_err("simulated step failure must trigger rollback");
    assert_eq!(tx_err.failed_step, 3);
    assert_eq!(
        rolled,
        vec![
            RollbackStep::Prune {
                name: "right".to_string(),
                version: ver("1.1.0"),
            },
            RollbackStep::Prune {
                name: "left".to_string(),
                version: ver("1.1.0"),
            },
            RollbackStep::Prune {
                name: "core".to_string(),
                version: ver("1.3.5"),
            },
        ]
    );
}

#[test]
fn proof_graft_resolver_multi_root_permutation_invariance() {
    // Two roots sharing a diamond leaf `shared`:
    //   alpha 1.0.0 -> shared >=1.0.0, <2.0.0
    //   beta  1.0.0 -> shared ~1.2.0
    //   gamma 1.0.0 -> alpha ^1.0.0, shared ^1.1.0
    // Unique solution: shared = 1.2.9, alpha = 1.0.0, beta = 1.0.0, gamma = 1.0.0
    let mut planner = GraftPlanner::new();
    planner.add_catalog_package(pkg("alpha", "1.0.0", &[("shared", ">=1.0.0, <2.0.0")]));
    planner.add_catalog_package(pkg("beta", "1.0.0", &[("shared", "~1.2.0")]));
    planner.add_catalog_package(pkg("gamma", "1.0.0", &[("alpha", "^1.0.0"), ("shared", "^1.1.0")]));
    planner.add_catalog_package(pkg("shared", "1.1.0", &[]));
    planner.add_catalog_package(pkg("shared", "1.2.0", &[]));
    planner.add_catalog_package(pkg("shared", "1.2.9", &[]));
    planner.add_catalog_package(pkg("shared", "1.3.0", &[]));
    planner.add_catalog_package(pkg("shared", "2.0.0", &[]));

    let roots = vec![
        ("alpha", req("^1.0.0")),
        ("beta", req("^1.0.0")),
        ("gamma", req("^1.0.0")),
    ];

    let mut expected_versions: BTreeMap<String, SemVer> = BTreeMap::new();
    expected_versions.insert("shared".to_string(), ver("1.2.9"));
    expected_versions.insert("alpha".to_string(), ver("1.0.0"));
    expected_versions.insert("beta".to_string(), ver("1.0.0"));
    expected_versions.insert("gamma".to_string(), ver("1.0.0"));

    for perm in all_permutations(&roots) {
        let plan = planner
            .plan_graft(&perm)
            .expect("multi-root diamond must resolve");
        let chosen: BTreeMap<String, SemVer> = plan
            .steps
            .iter()
            .map(|s| (s.name().to_string(), s.target_version()))
            .collect();
        assert_eq!(chosen, expected_versions);

        // Verify topological ordering holds for every permutation.
        let pos: BTreeMap<&str, usize> = plan
            .steps
            .iter()
            .enumerate()
            .map(|(i, s)| (s.name(), i))
            .collect();
        assert!(pos["shared"] < pos["alpha"]);
        assert!(pos["shared"] < pos["beta"]);
        assert!(pos["shared"] < pos["gamma"]);
        assert!(pos["alpha"] < pos["gamma"]);
    }
}

#[test]
fn proof_graft_resolver_cycle_and_conflict_rejection() {
    // 1. Self-cycle: a -> a
    {
        let mut p = GraftPlanner::new();
        p.add_catalog_package(pkg("a", "1.0.0", &[("a", "^1.0.0")]));
        match p.plan_graft_one("a", req("^1.0.0")) {
            Err(ResolveError::Cycle { path }) => {
                assert_eq!(path, vec!["a".to_string(), "a".to_string()]);
            }
            other => panic!("expected self-cycle rejection, got {:?}", other),
        }
    }

    // 2. 3-node cycle hidden beneath a diamond entry: root -> b -> c -> d -> b
    //    Verified across all 4! = 24 catalog insertion permutations.
    let cycle_specs = vec![
        pkg("root", "1.0.0", &[("b", "^1.0.0")]),
        pkg("b", "1.0.0", &[("c", "^1.0.0")]),
        pkg("c", "1.0.0", &[("d", "^1.0.0")]),
        pkg("d", "1.0.0", &[("b", "^1.0.0")]),
    ];
    for perm in all_permutations(&cycle_specs) {
        let mut p = GraftPlanner::new();
        for s in perm {
            p.add_catalog_package(s);
        }
        match p.plan_graft_one("root", req("^1.0.0")) {
            Err(ResolveError::Cycle { path }) => {
                assert!(path.len() >= 2, "cycle path must contain repeated node");
                assert_eq!(
                    path.first(),
                    path.last(),
                    "cycle path must start and end on the repeated package"
                );
            }
            other => panic!("expected Cycle error, got {:?}", other),
        }
    }

    // 3. Unresolvable diamond version conflict:
    //    app -> left ^1.0.0, right ^1.0.0
    //    left 1.0.0 -> core ^1.0.0
    //    right 1.0.0 -> core ^2.0.0
    //    core: 1.5.0, 2.1.0 (disjoint ranges, no single version satisfies both)
    {
        let mut p = GraftPlanner::new();
        p.add_catalog_package(pkg("app", "1.0.0", &[("left", "^1.0.0"), ("right", "^1.0.0")]));
        p.add_catalog_package(pkg("left", "1.0.0", &[("core", "^1.0.0")]));
        p.add_catalog_package(pkg("right", "1.0.0", &[("core", "^2.0.0")]));
        p.add_catalog_package(pkg("core", "1.5.0", &[]));
        p.add_catalog_package(pkg("core", "2.1.0", &[]));

        match p.plan_graft_one("app", req("^1.0.0")) {
            Err(ResolveError::Conflict { package, .. }) => {
                assert_eq!(package, "core");
            }
            other => panic!("expected Conflict on core, got {:?}", other),
        }
    }

    // 4. Conflict with an already-grafted package's locked dependency range.
    {
        let mut p = GraftPlanner::new();
        p.add_grafted_package(pkg("pinned-app", "1.0.0", &[("libssl", "^1.0.0")]));
        p.add_grafted_package(pkg("libssl", "1.2.0", &[]));
        p.add_catalog_package(pkg("libssl", "1.2.0", &[]));
        p.add_catalog_package(pkg("libssl", "2.0.0", &[]));
        p.add_catalog_package(pkg("new-app", "1.0.0", &[("libssl", "^2.0.0")]));

        match p.plan_graft_one("new-app", req("^1.0.0")) {
            Err(ResolveError::Conflict { package, .. }) => {
                assert_eq!(package, "libssl");
            }
            other => panic!("expected Conflict with grafted constraint, got {:?}", other),
        }
    }

    // 5. Missing transitive dependency rejected with NotFound.
    {
        let mut p = GraftPlanner::new();
        p.add_catalog_package(pkg("app", "1.0.0", &[("ghost-dep", "^1.0.0")]));
        assert_eq!(
            p.plan_graft_one("app", req("^1.0.0")),
            Err(ResolveError::NotFound {
                package: "ghost-dep".to_string(),
            })
        );
    }
}
