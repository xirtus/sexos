// SPDX-License-Identifier: GPL-3.0-only
//! Formal property and shadow-model equivalence proofs for `sexfiles` core
//! storage, cryptography, compression, B+Tree extent mapping, snapshot diff
//! replication, and quota accounting modules.
//!
//! Host-runnable standalone:
//! ```text
//! rustc --edition=2021 --test tests/formal_sexfiles_aead_btree.rs -o /tmp/t_formal_sf && /tmp/t_formal_sf
//! ```

#[allow(dead_code)]
#[path = "../servers/sexfiles/src/compress.rs"]
mod compress;

#[allow(dead_code)]
#[path = "../servers/sexfiles/src/crypto_extent.rs"]
mod crypto_extent;

#[allow(dead_code)]
#[path = "../servers/sexfiles/src/extent_btree.rs"]
mod extent_btree;

#[allow(dead_code)]
#[path = "../servers/sexfiles/src/snapshot_diff.rs"]
mod snapshot_diff;

#[allow(dead_code)]
#[path = "../servers/sexfiles/src/quota_guard.rs"]
mod quota_guard;

use std::collections::{BTreeMap, HashSet};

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

    fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    fn next_u8(&mut self) -> u8 {
        (self.next_u64() >> 56) as u8
    }

    fn range_usize(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        debug_assert!(lo <= hi_inclusive);
        let span = (hi_inclusive - lo) as u64 + 1;
        lo + (self.next_u64() % span) as usize
    }

    fn range_u64(&mut self, lo: u64, hi_inclusive: u64) -> u64 {
        debug_assert!(lo <= hi_inclusive);
        let span = (hi_inclusive - lo).saturating_add(1);
        lo + (self.next_u64() % span)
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
// 1. ChaCha20-Poly1305 AEAD Soundness Proof
// ============================================================================

#[test]
fn proof_aead_200_random_lengths_round_trip() {
    let mut rng = Rng::new(0xAEAD_0001_CAFE_BABE);

    for case in 0..200usize {
        // Ensure boundary lengths (0, 1, 15, 16, 17, 63, 64, 65, 4096) are hit
        // alongside randomized lengths across 0..=4096.
        let len = match case {
            0 => 0,
            1 => 1,
            2 => 15,
            3 => 16,
            4 => 17,
            5 => 63,
            6 => 64,
            7 => 65,
            8 => 4096,
            _ => rng.range_usize(0, 4096),
        };

        let mut key = [0u8; crypto_extent::KEY_LEN];
        rng.fill_bytes(&mut key);

        let ctx = crypto_extent::ExtentContext {
            inode_id: rng.next_u64(),
            extent_idx: rng.next_u32(),
            generation: rng.next_u64(),
            flags: rng.next_u32(),
        };

        let plaintext = rng.random_vec(len);

        // 1. Allocating encrypt/decrypt round-trip.
        let sealed = crypto_extent::encrypt_extent(&key, &ctx, &plaintext)
            .expect("encrypt_extent must succeed");
        assert_eq!(sealed.len(), len + crypto_extent::TAG_LEN);
        if len >= 16 {
            assert_ne!(
                &sealed[..len],
                plaintext.as_slice(),
                "case {case}: ciphertext must not equal plaintext"
            );
        }

        let decrypted = crypto_extent::decrypt_extent(&key, &ctx, &sealed)
            .expect("decrypt_extent must succeed");
        assert_eq!(
            decrypted, plaintext,
            "case {case} (len={len}): decrypt round-trip mismatch"
        );

        // 2. In-place seal/open round-trip must produce identical ciphertext & tag.
        let mut in_place = plaintext.clone();
        let tag = crypto_extent::seal_extent_in_place(&key, &ctx, &mut in_place)
            .expect("seal_extent_in_place must succeed");
        assert_eq!(in_place.as_slice(), &sealed[..len]);
        assert_eq!(tag.as_slice(), &sealed[len..]);

        crypto_extent::open_extent_in_place(&key, &ctx, &mut in_place, &tag)
            .expect("open_extent_in_place must succeed");
        assert_eq!(in_place, plaintext);
    }

    // Short ciphertexts (< TAG_LEN) must always return CiphertextTooShort.
    let key = [0x5Au8; crypto_extent::KEY_LEN];
    let ctx = crypto_extent::ExtentContext {
        inode_id: 1,
        extent_idx: 0,
        generation: 1,
        flags: 0,
    };
    for short_len in 0..crypto_extent::TAG_LEN {
        let short_buf = vec![0xFFu8; short_len];
        assert_eq!(
            crypto_extent::decrypt_extent(&key, &ctx, &short_buf),
            Err(crypto_extent::CryptoError::CiphertextTooShort)
        );
    }
}

#[test]
fn proof_aead_nonce_uniqueness_across_distinct_tuples() {
    let mut rng = Rng::new(0xAEAD_0002_1234_5678);
    let mut seen_tuples: HashSet<(u64, u32, u64)> = HashSet::new();
    let mut seen_nonces: HashSet<[u8; crypto_extent::NONCE_LEN]> = HashSet::new();

    // Structured boundary grid: vary each coordinate independently, including
    // 0, 1, high-bit flips, and MAX values.
    let inodes = [0u64, 1, 2, 1 << 32, 1 << 63, u64::MAX - 1, u64::MAX];
    let extents = [0u32, 1, 2, 1 << 16, 1 << 31, u32::MAX - 1, u32::MAX];
    let gens = [0u64, 1, 2, 1 << 32, 1 << 63, u64::MAX - 1, u64::MAX];

    for &ino in &inodes {
        for &ext in &extents {
            for &gen in &gens {
                let n1 = crypto_extent::derive_nonce(ino, ext, gen);
                let n2 = crypto_extent::derive_nonce(ino, ext, gen);
                assert_eq!(n1, n2, "derive_nonce must be deterministic");
                assert!(seen_tuples.insert((ino, ext, gen)));
                assert!(
                    seen_nonces.insert(n1),
                    "nonce collision for ({ino}, {ext}, {gen})"
                );
            }
        }
    }

    // Plus 2,000 randomized distinct tuples.
    while seen_tuples.len() < 2_500 {
        let tuple = (rng.next_u64(), rng.next_u32(), rng.next_u64());
        if seen_tuples.insert(tuple) {
            let nonce = crypto_extent::derive_nonce(tuple.0, tuple.1, tuple.2);
            assert!(
                seen_nonces.insert(nonce),
                "nonce collision for random tuple {tuple:?}"
            );
        }
    }

    assert_eq!(seen_nonces.len(), seen_tuples.len());
}

#[test]
fn proof_aead_aad_binding_and_context_field_tamper_rejection() {
    let mut rng = Rng::new(0xAEAD_0003_FEED_FACE);
    let mut key = [0u8; crypto_extent::KEY_LEN];
    rng.fill_bytes(&mut key);

    let ctx = crypto_extent::ExtentContext {
        inode_id: 0x0123_4567_89AB_CDEF,
        extent_idx: 0xDEAD_BEEF,
        generation: 0x1122_3344_5566_7788,
        flags: 0xCAFE_BABE,
    };
    let plaintext = rng.random_vec(193);
    let sealed = crypto_extent::encrypt_extent(&key, &ctx, &plaintext).expect("encrypt");

    // Exhaustively flip every single bit of inode_id (64 bits).
    for bit in 0..64u32 {
        let bad_ctx = crypto_extent::ExtentContext {
            inode_id: ctx.inode_id ^ (1u64 << bit),
            ..ctx
        };
        assert_eq!(
            crypto_extent::decrypt_extent(&key, &bad_ctx, &sealed),
            Err(crypto_extent::CryptoError::AuthenticationFailed),
            "inode_id bit {bit} flip must fail authentication"
        );
    }

    // Exhaustively flip every single bit of extent_idx (32 bits).
    for bit in 0..32u32 {
        let bad_ctx = crypto_extent::ExtentContext {
            extent_idx: ctx.extent_idx ^ (1u32 << bit),
            ..ctx
        };
        assert_eq!(
            crypto_extent::decrypt_extent(&key, &bad_ctx, &sealed),
            Err(crypto_extent::CryptoError::AuthenticationFailed),
            "extent_idx bit {bit} flip must fail authentication"
        );
    }

    // Exhaustively flip every single bit of flags (32 bits, AAD-only binding).
    for bit in 0..32u32 {
        let bad_ctx = crypto_extent::ExtentContext {
            flags: ctx.flags ^ (1u32 << bit),
            ..ctx
        };
        assert_eq!(
            crypto_extent::decrypt_extent(&key, &bad_ctx, &sealed),
            Err(crypto_extent::CryptoError::AuthenticationFailed),
            "flags (AAD) bit {bit} flip must fail authentication"
        );
    }

    // Exhaustively flip every single bit of generation (64 bits, nonce-only binding).
    for bit in 0..64u32 {
        let bad_ctx = crypto_extent::ExtentContext {
            generation: ctx.generation ^ (1u64 << bit),
            ..ctx
        };
        assert_eq!(
            crypto_extent::decrypt_extent(&key, &bad_ctx, &sealed),
            Err(crypto_extent::CryptoError::AuthenticationFailed),
            "generation bit {bit} flip must fail authentication"
        );
    }

    // Exhaustively flip every single bit of the 16-byte raw AAD (128 bits).
    let nonce = ctx.nonce();
    let aad = ctx.aad();
    for byte_idx in 0..crypto_extent::EXTENT_AAD_LEN {
        for bit in 0..8u8 {
            let mut bad_aad = aad;
            bad_aad[byte_idx] ^= 1u8 << bit;
            let mut buf = sealed[..plaintext.len()].to_vec();
            let mut tag = [0u8; crypto_extent::TAG_LEN];
            tag.copy_from_slice(&sealed[plaintext.len()..]);
            assert_eq!(
                crypto_extent::aead_open_in_place(&key, &nonce, &bad_aad, &mut buf, &tag),
                Err(crypto_extent::CryptoError::AuthenticationFailed),
                "raw AAD byte {byte_idx} bit {bit} flip must fail"
            );
            assert!(
                buf.iter().all(|&b| b == 0),
                "buffer must be zeroized on AAD auth failure"
            );
        }
    }

    // Exhaustively flip every single bit of the 256-bit key.
    for byte_idx in 0..crypto_extent::KEY_LEN {
        for bit in 0..8u8 {
            let mut bad_key = key;
            bad_key[byte_idx] ^= 1u8 << bit;
            assert_eq!(
                crypto_extent::decrypt_extent(&bad_key, &ctx, &sealed),
                Err(crypto_extent::CryptoError::AuthenticationFailed),
                "key byte {byte_idx} bit {bit} flip must fail authentication"
            );
        }
    }
}

#[test]
fn proof_aead_exhaustive_single_bit_flip_rejection_and_zeroization() {
    let mut rng = Rng::new(0xAEAD_0004_BAAD_F00D);
    let mut key = [0u8; crypto_extent::KEY_LEN];
    rng.fill_bytes(&mut key);

    let lengths = [0usize, 1, 15, 16, 17, 63, 64, 65, 128, 257];
    let mut total_bit_flips = 0usize;

    for (idx, &len) in lengths.iter().enumerate() {
        let ctx = crypto_extent::ExtentContext {
            inode_id: 1000 + idx as u64,
            extent_idx: idx as u32,
            generation: 42 + idx as u64,
            flags: 0x03,
        };
        let plaintext = rng.random_vec(len);
        let sealed = crypto_extent::encrypt_extent(&key, &ctx, &plaintext).expect("encrypt");
        let ct_orig = &sealed[..len];
        let mut tag_orig = [0u8; crypto_extent::TAG_LEN];
        tag_orig.copy_from_slice(&sealed[len..]);

        // Flip EVERY single bit in ciphertext || tag.
        for byte_pos in 0..sealed.len() {
            for bit in 0..8u8 {
                let mut tampered = sealed.clone();
                tampered[byte_pos] ^= 1u8 << bit;

                // 1. decrypt_extent must reject.
                assert_eq!(
                    crypto_extent::decrypt_extent(&key, &ctx, &tampered),
                    Err(crypto_extent::CryptoError::AuthenticationFailed),
                    "len={len} byte={byte_pos} bit={bit}: decrypt_extent must reject"
                );

                // 2. open_extent_in_place must reject AND zeroize the entire buffer.
                let mut buf = ct_orig.to_vec();
                let mut tag = tag_orig;
                if byte_pos < len {
                    buf[byte_pos] ^= 1u8 << bit;
                } else {
                    tag[byte_pos - len] ^= 1u8 << bit;
                }
                assert_eq!(
                    crypto_extent::open_extent_in_place(&key, &ctx, &mut buf, &tag),
                    Err(crypto_extent::CryptoError::AuthenticationFailed),
                    "len={len} byte={byte_pos} bit={bit}: open_extent_in_place must reject"
                );
                assert!(
                    buf.iter().all(|&b| b == 0),
                    "len={len} byte={byte_pos} bit={bit}: failed open must zeroize plaintext buffer"
                );

                total_bit_flips += 1;
            }
        }
    }

    assert!(total_bit_flips >= 5_000, "expected >= 5000 exhaustive bit flips, got {total_bit_flips}");
}

// ============================================================================
// 2. LZ4-Lite Compression Invariant Proof
// ============================================================================

#[test]
fn proof_lz4_200_random_inputs_round_trip_and_zero_expansion() {
    let mut rng = Rng::new(0x1240_0001_5EED_C0DE);
    let mut raw_bypass_verified = 0usize;
    let mut lz4_compressed_verified = 0usize;

    for i in 0..200usize {
        let class = i % 4;
        let input: Vec<u8> = match class {
            // Class 0: All-zeros (50 inputs, lengths 0..=8192).
            0 => {
                let len = if i == 0 { 0 } else { rng.range_usize(1, 8192) };
                vec![0u8; len]
            }
            // Class 1: Repetitive / structured patterns (50 inputs).
            1 => {
                let len = rng.range_usize(1, 8192);
                let period = rng.range_usize(1, 48);
                let pat = rng.random_vec(period);
                (0..len).map(|idx| pat[idx % period]).collect()
            }
            // Class 2: Mixed incompressible + compressible runs (50 inputs).
            2 => {
                let mut buf = Vec::new();
                let segs = rng.range_usize(2, 10);
                for s in 0..segs {
                    let seg_len = rng.range_usize(8, 600);
                    if s % 2 == 0 {
                        buf.extend_from_slice(&rng.random_vec(seg_len));
                    } else {
                        let fill = rng.next_u8();
                        buf.extend(std::iter::repeat(fill).take(seg_len));
                    }
                }
                buf
            }
            // Class 3: High-entropy PRNG inputs (50 inputs, lengths 64..=8192).
            _ => {
                let len = rng.range_usize(64, 8192);
                rng.random_vec(len)
            }
        };

        let encoded = compress::compress_block(&input).expect("compress_block must succeed");

        // Invariant 1: Never expands past HEADER_LEN + input.len().
        let max_len = compress::max_encoded_len(input.len()).unwrap();
        assert!(
            encoded.len() <= max_len,
            "case {i} (class={class}, len={}): encoded {} > max {}",
            input.len(),
            encoded.len(),
            max_len
        );

        // Invariant 2: Declared uncompressed length matches exactly.
        assert_eq!(
            compress::declared_uncompressed_len(&encoded),
            Ok(input.len()),
            "case {i}: declared length mismatch"
        );

        let is_raw = compress::is_raw_block(&encoded).expect("valid header");
        if is_raw {
            // Raw bypass must store verbatim bytes with zero payload expansion.
            assert_eq!(encoded[0] & 0x0F, compress::FLAG_RAW);
            assert_eq!(encoded.len(), compress::HEADER_LEN + input.len());
            assert_eq!(&encoded[compress::HEADER_LEN..], input.as_slice());
            raw_bypass_verified += 1;
        } else {
            // Compressed payload must be strictly smaller than raw input.
            assert_eq!(encoded[0] & 0x0F, compress::FLAG_LZ4_LITE);
            assert!(encoded.len() < compress::HEADER_LEN + input.len());
            lz4_compressed_verified += 1;
        }

        // High-entropy PRNG inputs (len >= 64) must trigger FLAG_RAW with zero payload expansion.
        if class == 3 {
            assert!(
                is_raw,
                "case {i}: high-entropy PRNG input (len={}) must bypass via FLAG_RAW",
                input.len()
            );
            assert_eq!(encoded.len(), compress::HEADER_LEN + input.len());
        }

        // Invariant 3: Bit-exact round-trip decompression.
        let decoded = compress::decompress_block(&encoded, input.len())
            .expect("decompress_block must succeed");
        assert_eq!(decoded, input, "case {i}: bit-exact round-trip failed");

        // Invariant 4: Strict max_out_len enforcement.
        if !input.is_empty() {
            assert_eq!(
                compress::decompress_block(&encoded, input.len() - 1),
                Err(compress::CompressError::ExceedsMaxOutLen)
            );
        }
    }

    assert!(raw_bypass_verified >= 50, "expected >= 50 FLAG_RAW cases");
    assert!(lz4_compressed_verified >= 80, "expected >= 80 LZ4-lite compressed cases");
}

#[test]
fn proof_lz4_1000_corrupted_streams_zero_panics() {
    let mut rng = Rng::new(0x1240_0002_DEAD_C0DE);

    // Prepare a valid compressed template to mutate for half the corpus.
    let mut template_src = Vec::with_capacity(2048);
    for i in 0..128usize {
        template_src.extend_from_slice(b"SexFiles-Block-");
        template_src.push((i % 13) as u8);
    }
    let valid_encoded = compress::compress_block(&template_src).expect("compress template");
    assert!(!compress::is_raw_block(&valid_encoded).unwrap());

    const MAX_OUT: usize = 16_384;

    for i in 0..1_000usize {
        let stream: Vec<u8> = if i < 250 {
            // Pure random bytes (0..=512).
            let len = rng.range_usize(0, 512);
            rng.random_vec(len)
        } else if i < 500 {
            // Random payload with forced valid LZ4-lite header and bounded orig_len
            // to exercise deep decoder token/offset/extra-length/overlap paths.
            let payload_len = rng.range_usize(0, 256);
            let orig_len = rng.range_usize(0, MAX_OUT) as u32;
            let mut buf = Vec::with_capacity(compress::HEADER_LEN + payload_len);
            let mode = if i % 4 == 0 {
                compress::FLAG_RAW
            } else {
                compress::FLAG_LZ4_LITE
            };
            buf.push(0xA0 | mode);
            buf.extend_from_slice(&orig_len.to_le_bytes());
            buf.extend_from_slice(&rng.random_vec(payload_len));
            buf
        } else {
            // Randomly mutate valid compressed stream (bit flips, truncations,
            // trailing garbage, or header corruption).
            let mut mutated = valid_encoded.clone();
            match i % 4 {
                0 => {
                    let flips = rng.range_usize(1, 8);
                    for _ in 0..flips {
                        let pos = rng.range_usize(0, mutated.len() - 1);
                        mutated[pos] ^= 1u8 << rng.range_usize(0, 7);
                    }
                }
                1 => {
                    let cut = rng.range_usize(0, mutated.len() - 1);
                    mutated.truncate(cut);
                }
                2 => {
                    let extra = rng.range_usize(1, 32);
                    mutated.extend_from_slice(&rng.random_vec(extra));
                }
                _ => {
                    let pos = rng.range_usize(0, mutated.len() - 1);
                    mutated[pos] = rng.next_u8();
                }
            }
            mutated
        };

        // Must never panic; if it succeeds, output length must respect MAX_OUT
        // and match declared header length.
        if let Ok(out) = compress::decompress_block(&stream, MAX_OUT) {
            assert!(out.len() <= MAX_OUT);
            assert_eq!(Ok(out.len()), compress::declared_uncompressed_len(&stream));
        }
    }
}

// ============================================================================
// 3. ExtentBTree Shadow-Model Equivalence Proof
// ============================================================================

#[test]
fn proof_extent_btree_2000_ops_shadow_model_equivalence() {
    use extent_btree::{
        ExtentBTree, FileExtent, EXTENT_FLAG_COMPRESSED, EXTENT_FLAG_ENCRYPTED, EXTENT_FLAG_NONE,
        EXTENT_FLAG_SHARED,
    };

    let mut rng = Rng::new(0xB7EE_2000_A1B2_C3D4);
    let mut tree = ExtentBTree::new();
    // Flat reference shadow model: logical_block -> physical_block
    let mut shadow_phys: BTreeMap<u64, u64> = BTreeMap::new();
    // Companion flag map: logical_block -> flags
    let mut shadow_flags: BTreeMap<u64, u32> = BTreeMap::new();

    const DOMAIN: u64 = 1_600;
    let flag_palette = [
        EXTENT_FLAG_NONE,
        EXTENT_FLAG_COMPRESSED,
        EXTENT_FLAG_ENCRYPTED,
        EXTENT_FLAG_SHARED,
    ];

    let mut max_observed_height = 1usize;
    let mut op_insert = 0usize;
    let mut op_lookup = 0usize;
    let mut op_range = 0usize;
    let mut op_punch = 0usize;
    let mut op_truncate = 0usize;
    let mut op_split = 0usize;

    for step in 0..2_000usize {
        // Weight insertions higher in the first 400 steps to build a deep
        // multi-level B+Tree (height >= 3), then mix all operations freely.
        let roll = rng.range_usize(0, 99);
        let choice = if step < 400 {
            if roll < 70 { 0 } else if roll < 80 { 1 } else if roll < 88 { 2 } else { 3 }
        } else {
            match roll {
                0..=39 => 0,  // insert
                40..=57 => 1, // lookup
                58..=72 => 2, // lookup_range
                73..=87 => 3, // punch_hole
                88..=94 => 4, // truncate
                _ => 5,       // split_extent
            }
        };

        match choice {
            0 => {
                // Insert extent (sometimes coalescable with predecessor, sometimes random).
                let lb = rng.range_u64(0, DOMAIN - 1);
                let count = rng.range_u64(1, 24).min(DOMAIN - lb);
                let flags = flag_palette[rng.range_usize(0, flag_palette.len() - 1)];

                let phys = if lb > 0 && rng.range_usize(0, 2) == 0 {
                    // Encourage adjacent coalescing when predecessor exists.
                    if let Some(&prev_phys) = shadow_phys.get(&(lb - 1)) {
                        prev_phys + 1
                    } else {
                        10_000 + rng.range_u64(0, 500_000)
                    }
                } else {
                    10_000 + rng.range_u64(0, 500_000)
                };

                let ext = FileExtent::new(lb, phys, count, flags);
                tree.insert(ext).expect("valid insert must succeed");

                for off in 0..count {
                    shadow_phys.insert(lb + off, phys + off);
                    shadow_flags.insert(lb + off, flags);
                }
                op_insert += 1;
            }
            1 => {
                // Point lookup verification on 16 random logical blocks.
                for _ in 0..16 {
                    let q = rng.range_u64(0, DOMAIN + 16);
                    let got = tree.lookup(q);
                    match shadow_phys.get(&q) {
                        None => assert!(
                            got.is_none(),
                            "step {step}: expected hole at {q}, got {got:?}"
                        ),
                        Some(&expected_phys) => {
                            let m = got.unwrap_or_else(|| {
                                panic!("step {step}: missing mapping at {q}")
                            });
                            assert_eq!(m.physical_block, expected_phys, "step {step} lb={q}");
                            assert_eq!(m.flags, shadow_flags[&q], "step {step} lb={q} flags");
                            assert!(m.contiguous_blocks >= 1);
                            // Every block claimed contiguous must match shadow_phys.
                            for d in 0..m.contiguous_blocks {
                                assert_eq!(
                                    shadow_phys.get(&(q + d)),
                                    Some(&(expected_phys + d)),
                                    "step {step}: contiguous run mismatch at lb={}",
                                    q + d
                                );
                                assert_eq!(shadow_flags.get(&(q + d)), Some(&m.flags));
                            }
                        }
                    }
                }
                op_lookup += 1;
            }
            2 => {
                // Range lookup verification against shadow model.
                let start = rng.range_u64(0, DOMAIN);
                let count = rng.range_u64(0, 128);
                let end = start + count;
                let got_extents = tree.lookup_range(start, count);

                // Reconstruct per-block map within [start, end) from returned extents.
                let mut got_blocks: BTreeMap<u64, (u64, u32)> = BTreeMap::new();
                let mut prev_end: Option<u64> = None;
                for ext in &got_extents {
                    // Must be strictly ascending and non-overlapping.
                    if let Some(pe) = prev_end {
                        assert!(ext.logical_block >= pe, "step {step}: unsorted/overlapping range result");
                    }
                    prev_end = Some(ext.logical_end());
                    // Every returned extent must actually overlap [start, end).
                    assert!(ext.logical_end() > start && ext.logical_block < end);

                    let lo = ext.logical_block.max(start);
                    let hi = ext.logical_end().min(end);
                    for lb in lo..hi {
                        let pb = ext.physical_block + (lb - ext.logical_block);
                        assert!(got_blocks.insert(lb, (pb, ext.flags)).is_none());
                    }
                }

                let expected_blocks: BTreeMap<u64, (u64, u32)> = shadow_phys
                    .range(start..end)
                    .map(|(&lb, &pb)| (lb, (pb, shadow_flags[&lb])))
                    .collect();

                assert_eq!(
                    got_blocks, expected_blocks,
                    "step {step}: lookup_range({start}, {count}) diverged from shadow model"
                );
                op_range += 1;
            }
            3 => {
                // Punch hole over random range.
                let start = rng.range_u64(0, DOMAIN);
                let count = rng.range_u64(0, 64);
                let freed = tree.punch_hole(start, count);

                let end = start.saturating_add(count);
                let keys_to_remove: Vec<u64> = shadow_phys
                    .range(start..end)
                    .map(|(&k, _)| k)
                    .collect();
                let expected_freed = keys_to_remove.len() as u64;
                for k in keys_to_remove {
                    shadow_phys.remove(&k);
                    shadow_flags.remove(&k);
                }
                assert_eq!(
                    freed, expected_freed,
                    "step {step}: punch_hole({start}, {count}) freed mismatch"
                );
                op_punch += 1;
            }
            4 => {
                // Truncate to random length (occasionally down to 0 to test full collapse).
                let new_len = if rng.range_usize(0, 15) == 0 {
                    0
                } else {
                    rng.range_u64(0, DOMAIN + 32)
                };
                let freed = tree.truncate(new_len);

                let keys_to_remove: Vec<u64> = shadow_phys
                    .range(new_len..)
                    .map(|(&k, _)| k)
                    .collect();
                let expected_freed = keys_to_remove.len() as u64;
                for k in keys_to_remove {
                    shadow_phys.remove(&k);
                    shadow_flags.remove(&k);
                }
                assert_eq!(
                    freed, expected_freed,
                    "step {step}: truncate({new_len}) freed mismatch"
                );
                op_truncate += 1;
            }
            _ => {
                // Split extent at a random logical block (mappings must be unchanged).
                let split_at = rng.range_u64(0, DOMAIN);
                let _ = tree.split_extent(split_at).expect("split_extent must not error");
                op_split += 1;
            }
        }

        // Verify structural B+Tree invariants after EVERY SINGLE mutation!
        tree.verify_invariants()
            .unwrap_or_else(|err| panic!("step {step}: verify_invariants failed: {err}"));

        // Verify cached total_blocks matches shadow cardinality after every step.
        assert_eq!(
            tree.total_blocks(),
            shadow_phys.len() as u64,
            "step {step}: total_blocks mismatch"
        );

        let h = tree.fragmentation_stats().tree_height;
        if h > max_observed_height {
            max_observed_height = h;
        }

        // Full exhaustive sweep every 200 steps (and on final step).
        if step % 200 == 199 || step == 1_999 {
            let mut reconstructed_phys = BTreeMap::new();
            let mut reconstructed_flags = BTreeMap::new();
            for ext in tree.extents() {
                for off in 0..ext.block_count {
                    let lb = ext.logical_block + off;
                    assert!(
                        reconstructed_phys
                            .insert(lb, ext.physical_block + off)
                            .is_none(),
                        "step {step}: overlapping extent at lb={lb}"
                    );
                    reconstructed_flags.insert(lb, ext.flags);
                }
            }
            assert_eq!(reconstructed_phys, shadow_phys, "step {step}: full sweep phys mismatch");
            assert_eq!(reconstructed_flags, shadow_flags, "step {step}: full sweep flags mismatch");
        }
    }

    assert!(
        max_observed_height >= 2,
        "expected multi-level B+Tree splits during 2000 ops, max height was {max_observed_height}"
    );
    assert!(op_insert > 0 && op_lookup > 0 && op_range > 0 && op_punch > 0 && op_truncate > 0 && op_split > 0);
}

// ============================================================================
// 4. SnapshotDiff Convergence Proof
// ============================================================================

#[test]
fn proof_snapshot_diff_50_random_mutations_bit_exact_convergence() {
    use snapshot_diff::{
        apply_send_stream, decode_send_stream, diff_snapshots, encode_send_stream, InodeKind,
        InodeMeta, SnapshotDiffError, SnapshotInode, SnapshotTree,
    };

    let mut rng = Rng::new(0x5A95_D1FF_0050_BEEF);

    let mut base = SnapshotTree::new(1, 1);
    base.insert_inode(SnapshotInode::new(
        1,
        0,
        "/",
        InodeKind::Directory,
        InodeMeta {
            mode: 0o755,
            uid: 0,
            gid: 0,
            size: 0,
            mtime_ns: 1,
            flags: 0,
        },
    ))
    .unwrap();

    let mut next_inode_id: u64 = 2;
    let kinds = [InodeKind::File, InodeKind::Directory, InodeKind::Symlink];

    // Seed initial tree with 8 files/dirs.
    for _ in 0..8 {
        let id = next_inode_id;
        next_inode_id += 1;
        let kind = kinds[rng.range_usize(0, 2)];
        let mut node = SnapshotInode::new(
            id,
            1,
            format!("init_{id}"),
            kind,
            InodeMeta {
                mode: 0o644,
                uid: 1000,
                gid: 1000,
                size: 0,
                mtime_ns: 10,
                flags: 0,
            },
        );
        if kind == InodeKind::File {
            let off = rng.range_u64(0, 4096);
            let len = rng.range_usize(1, 512);
            let data = rng.random_vec(len);
            node.write_extent(off, &data).unwrap();
            node.meta.size = off + len as u64;
        }
        base.insert_inode(node).unwrap();
    }

    let mut total_ops_applied = 0usize;

    // 50 randomized snapshot transition rounds (each applying 4..=16 mutations:
    // create, delete, rename, write extent, punch hole, set_meta, kind-replace).
    for round in 1..=50u64 {
        let mut target = base.clone();
        target.snapshot_id = round + 1;
        target.generation = round + 1;

        let mutations = rng.range_usize(4, 16);
        for m in 0..mutations {
            let live_ids: Vec<u64> = target.inodes.keys().copied().filter(|&id| id != 1).collect();
            let action = rng.range_usize(0, 5);

            match action {
                0 => {
                    // Create new inode (file, dir, or symlink).
                    let id = next_inode_id;
                    next_inode_id += 1;
                    let kind = kinds[rng.range_usize(0, 2)];
                    let parent = if !live_ids.is_empty() && rng.range_usize(0, 2) == 0 {
                        live_ids[rng.range_usize(0, live_ids.len() - 1)]
                    } else {
                        1
                    };
                    let mut node = SnapshotInode::new(
                        id,
                        parent,
                        format!("f_{round}_{m}_{id}"),
                        kind,
                        InodeMeta {
                            mode: 0o600 + (rng.next_u32() & 0o177),
                            uid: rng.next_u32() % 4,
                            gid: rng.next_u32() % 4,
                            size: 0,
                            mtime_ns: round * 1000 + m as u64,
                            flags: rng.next_u32() & 0x0F,
                        },
                    );
                    if kind == InodeKind::File {
                        let off = rng.range_u64(0, 2048);
                        let len = rng.range_usize(1, 300);
                        let data = rng.random_vec(len);
                        node.write_extent(off, &data).unwrap();
                        node.meta.size = off + len as u64;
                    }
                    target.insert_inode(node).unwrap();
                }
                1 if live_ids.len() > 3 => {
                    // Delete an existing inode.
                    let victim = live_ids[rng.range_usize(0, live_ids.len() - 1)];
                    target.remove_inode(victim).unwrap();
                }
                2 if !live_ids.is_empty() => {
                    // Rename / reparent an existing inode.
                    let id = live_ids[rng.range_usize(0, live_ids.len() - 1)];
                    let new_parent = if rng.range_usize(0, 1) == 0 {
                        1
                    } else {
                        live_ids[rng.range_usize(0, live_ids.len() - 1)]
                    };
                    target
                        .rename_inode(id, new_parent, format!("ren_{round}_{m}_{id}"))
                        .unwrap();
                }
                3 if !live_ids.is_empty() => {
                    // Write extent (overlapping, adjacent, partial patch, or sparse).
                    let id = live_ids[rng.range_usize(0, live_ids.len() - 1)];
                    let off = rng.range_u64(0, 4096);
                    let len = rng.range_usize(1, 512);
                    let data = rng.random_vec(len);
                    target.write_extent(id, off, &data).unwrap();
                    let mut meta = target.get_inode(id).unwrap().meta;
                    meta.size = meta.size.max(off + len as u64);
                    meta.mtime_ns = round * 1000 + m as u64;
                    target.set_meta(id, meta).unwrap();
                }
                4 if !live_ids.is_empty() => {
                    // Punch hole across existing or sparse byte ranges.
                    let id = live_ids[rng.range_usize(0, live_ids.len() - 1)];
                    let off = rng.range_u64(0, 4096);
                    let len = rng.range_u64(1, 1024);
                    target.punch_hole(id, off, len).unwrap();
                    let mut meta = target.get_inode(id).unwrap().meta;
                    meta.mtime_ns = round * 1000 + m as u64;
                    target.set_meta(id, meta).unwrap();
                }
                _ if !live_ids.is_empty() => {
                    // Update metadata or replace inode kind in place.
                    let id = live_ids[rng.range_usize(0, live_ids.len() - 1)];
                    if rng.range_usize(0, 3) == 0 {
                        let old = target.remove_inode(id).unwrap();
                        let new_kind = match old.kind {
                            InodeKind::File => InodeKind::Symlink,
                            InodeKind::Symlink => InodeKind::Directory,
                            InodeKind::Directory => InodeKind::File,
                        };
                        let mut repl = SnapshotInode::new(
                            id,
                            old.parent,
                            old.name,
                            new_kind,
                            InodeMeta {
                                mtime_ns: round * 1000 + m as u64,
                                ..old.meta
                            },
                        );
                        if new_kind == InodeKind::File {
                            repl.write_extent(0, &rng.random_vec(64)).unwrap();
                        }
                        target.insert_inode(repl).unwrap();
                    } else {
                        let mut meta = target.get_inode(id).unwrap().meta;
                        meta.flags ^= rng.next_u32() & 0xFF;
                        meta.mtime_ns = round * 1000 + m as u64;
                        target.set_meta(id, meta).unwrap();
                    }
                }
                _ => {}
            }
        }

        // Compute diff -> encode -> decode -> apply -> assert bit-for-bit convergence.
        let ops = diff_snapshots(&base, &target);
        total_ops_applied += ops.len();

        let stream = encode_send_stream(
            base.snapshot_id,
            target.snapshot_id,
            target.generation,
            &ops,
        )
        .expect("encode_send_stream must succeed");

        let decoded = decode_send_stream(&stream).expect("decode_send_stream must succeed");
        assert_eq!(decoded.ops, ops, "round {round}: decoded ops mismatch");
        assert_eq!(decoded.base_snapshot_id, base.snapshot_id);
        assert_eq!(decoded.target_snapshot_id, target.snapshot_id);
        assert_eq!(decoded.target_generation, target.generation);

        let applied = apply_send_stream(&base, &stream).expect("apply_send_stream must succeed");
        assert_eq!(applied, target, "round {round}: tree convergence failed");
        assert_eq!(
            applied.tree_sha256(),
            target.tree_sha256(),
            "round {round}: tree SHA-256 mismatch"
        );

        // Verify tamper detection on a random byte of this round's stream.
        let flip_pos = rng.range_usize(0, stream.len() - 1);
        let mut tampered = stream.clone();
        tampered[flip_pos] ^= 1u8 << rng.range_usize(0, 7);
        assert!(
            matches!(
                decode_send_stream(&tampered),
                Err(SnapshotDiffError::InvalidMagic
                    | SnapshotDiffError::UnsupportedVersion(_)
                    | SnapshotDiffError::HeaderChecksumMismatch
                    | SnapshotDiffError::Fnv1aChecksumMismatch
                    | SnapshotDiffError::Sha256ChecksumMismatch)
            ),
            "round {round}: flipped byte {flip_pos} must be rejected"
        );

        // Chain: advance base to the verified target for the next incremental hop.
        base = applied;
    }

    assert!(total_ops_applied >= 100, "expected >= 100 diff ops across 50 rounds");
}

// ============================================================================
// 5. QuotaGuard Accounting Conservation Proof
// ============================================================================

#[test]
fn proof_quota_guard_conservation_and_ceiling_invariants() {
    use quota_guard::{QuotaDecision, QuotaGuard, QuotaLimits};

    let mut rng = Rng::new(0x0000_0005_007A_60A4);
    const GLOBAL_CAP: u64 = 100_000;
    let mut guard = QuotaGuard::with_global_hard_bytes(GLOBAL_CAP);

    let principals = [1u64, 2, 3, 4];
    let mut limits_map: BTreeMap<u64, QuotaLimits> = BTreeMap::new();
    for &p in &principals {
        let lim = QuotaLimits {
            soft_bytes: 20_000,
            hard_bytes: 40_000,
            max_inodes: 50,
            max_iops_burst: 20,
        };
        guard.register_principal_with_rate(p, lim, 100, 0).unwrap();
        limits_map.insert(p, lim);
    }

    let mut active: Vec<(u64, u64, u64, u64)> = Vec::new(); // (res_id, principal, bytes, inodes)
    let mut now_ms = 0u64;

    for _ in 0..500 {
        now_ms += rng.range_u64(0, 25);
        let op = rng.range_usize(0, 3);
        let p = principals[rng.range_usize(0, principals.len() - 1)];

        match op {
            0 => {
                // Reserve
                let bytes = rng.range_u64(1, 8_000);
                let inodes = rng.range_u64(0, 3);
                let out = guard.reserve(p, bytes, inodes, now_ms).unwrap();
                if let Some(res) = out.reservation {
                    assert!(out.decision.is_allowed());
                    active.push((res.id, p, bytes, inodes));
                } else {
                    assert!(matches!(
                        out.decision,
                        QuotaDecision::DenyQuotaExceeded | QuotaDecision::DenyRateLimited
                    ));
                }
            }
            1 if !active.is_empty() => {
                // Commit (possibly partial physical bytes)
                let idx = rng.range_usize(0, active.len() - 1);
                let (id, _p, bytes, inodes) = active.swap_remove(idx);
                let actual_phys = rng.range_u64(0, bytes);
                let actual_inodes = rng.range_u64(0, inodes);
                guard.commit(id, bytes, actual_phys, actual_inodes).unwrap();
            }
            2 if !active.is_empty() => {
                // Rollback
                let idx = rng.range_usize(0, active.len() - 1);
                let (id, _p, _b, _i) = active.swap_remove(idx);
                guard.rollback(id).unwrap();
            }
            _ => {
                // Release up to committed usage
                let u = guard.usage(p).unwrap();
                if u.committed_bytes > 0 || u.committed_inodes > 0 {
                    let rel_b = rng.range_u64(0, u.committed_bytes);
                    let rel_i = rng.range_u64(0, u.committed_inodes);
                    guard.release(p, rel_b, rel_i).unwrap();
                }
            }
        }

        // Verify conservation & hard ceiling invariants after every operation.
        let mut sum_committed = 0u64;
        let mut sum_reserved = 0u64;
        for &pr in &principals {
            let u = guard.usage(pr).unwrap();
            let lim = limits_map[&pr];
            assert!(u.effective_bytes() <= lim.hard_bytes);
            assert!(u.effective_inodes() <= lim.max_inodes);
            sum_committed += u.committed_bytes;
            sum_reserved += u.reserved_bytes;
        }
        let (gc, gr) = guard.global_bytes();
        assert_eq!(gc, sum_committed);
        assert_eq!(gr, sum_reserved);
        assert!(gc + gr <= GLOBAL_CAP);
    }
}
