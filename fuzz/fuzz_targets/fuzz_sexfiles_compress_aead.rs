// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../servers/sexfiles/src/compress.rs"]
mod compress;

#[allow(dead_code)]
#[path = "../../servers/sexfiles/src/crypto_extent.rs"]
mod crypto_extent;

#[allow(dead_code)]
#[path = "../../servers/sexfiles/src/extent_btree.rs"]
mod extent_btree;

#[allow(dead_code)]
#[path = "../../servers/sexfiles/src/snapshot_diff.rs"]
mod snapshot_diff;

#[allow(dead_code)]
#[path = "../../servers/sexfiles/src/quota_guard.rs"]
mod quota_guard;

use compress::{
    compress_block, compress_block_with_config, compress_into, declared_uncompressed_len,
    decompress_block, decompress_into, is_raw_block, max_encoded_len, parse_header, CompressConfig,
    FLAG_LZ4_LITE, FLAG_RAW, HEADER_LEN,
};
use crypto_extent::{
    aead_decrypt, aead_encrypt, aead_open_in_place, aead_seal_in_place, ct_eq_tag, decrypt_extent,
    derive_aad, derive_nonce, encrypt_extent, open_extent_in_place, seal_extent_in_place,
    zeroize_bytes, CryptoError, ExtentContext, KEY_LEN, NONCE_LEN, TAG_LEN,
};
use extent_btree::{
    ExtentBTree, FileExtent, EXTENT_FLAG_COMPRESSED, EXTENT_FLAG_ENCRYPTED, EXTENT_FLAG_NONE,
    EXTENT_FLAG_SHARED, EXTENT_FLAG_UNWRITTEN,
};
use quota_guard::{QuotaGuard, QuotaLimits};
use snapshot_diff::{
    apply_send_stream, decode_send_stream, diff_snapshots, encode_send_stream, fnv1a_64, sha256,
    InodeKind, InodeMeta, SnapshotInode, SnapshotTree, SEND_STREAM_MAGIC, SEND_STREAM_VERSION,
    STREAM_FLAG_INTEGRITY_DUAL,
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

    fn next_u64(&mut self) -> u64 {
        let lo = self.next_u32() as u64;
        let hi = self.next_u32() as u64;
        lo | (hi << 32)
    }

    fn next_bytes(&mut self, len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
    }

    fn next_array<const N: usize>(&mut self) -> [u8; N] {
        let mut arr = [0u8; N];
        for b in &mut arr {
            *b = self.next_u8();
        }
        arr
    }

    fn next_name(&mut self, max_len: usize) -> String {
        let len = 1 + ((self.next_u8() as usize) % max_len.max(1));
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = match b % 29 {
                0..=25 => (b'a' + (b % 26)) as char,
                26 => '.',
                27 => '_',
                _ => '-',
            };
            s.push(ch);
        }
        s
    }
}

fn fuzz_compress(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-byte header inspection & decompression (must never panic).
    let _ = parse_header(raw);
    let _ = is_raw_block(raw);
    let _ = declared_uncompressed_len(raw);
    let max_out = 1 + (cur.next_u16() as usize % 8192);
    let _ = decompress_block(raw, max_out);
    let mut scratch = vec![0u8; max_out.min(2048)];
    let _ = decompress_into(raw, &mut scratch, max_out);

    // 2. Forge a valid header with arbitrary payload to penetrate LZ4-lite token decoding.
    let forged_mode = if cur.next_bool() {
        0xA0 | FLAG_LZ4_LITE
    } else {
        0xA0 | FLAG_RAW
    };
    let forged_orig_len = (cur.next_u16() as u32) % 4096;
    let payload_slice = &raw[..raw.len().min(1024)];
    let mut forged = Vec::with_capacity(HEADER_LEN + payload_slice.len());
    forged.push(forged_mode);
    forged.extend_from_slice(&forged_orig_len.to_le_bytes());
    forged.extend_from_slice(payload_slice);
    let _ = decompress_block(&forged, 4096);

    // 3. Round-trip compress -> decompress on arbitrary raw slice.
    let ratio = match cur.next_u8() % 6 {
        0 => 0,
        1 => 1,
        2 => 500,
        3 => 950,
        4 => 1000,
        _ => cur.next_u16(),
    };
    let cfg = CompressConfig {
        max_ratio_permille: ratio,
    };
    let slice = &raw[..raw.len().min(2048)];
    if let Ok(encoded) = compress_block_with_config(slice, cfg) {
        let decoded = decompress_block(&encoded, slice.len() + 16)
            .expect("valid compressed block must decompress cleanly");
        assert_eq!(decoded, slice);
    }

    // 4. Highly compressible repeated input to exercise LZ4 match chains & extended lengths.
    let unit = &raw[..raw.len().min(32).max(1)];
    let mut repeated = Vec::with_capacity(unit.len() * 12);
    for _ in 0..12 {
        repeated.extend_from_slice(unit);
    }
    if let Ok(encoded) = compress_block(&repeated) {
        let decoded = decompress_block(&encoded, repeated.len())
            .expect("repeated block must decompress cleanly");
        assert_eq!(decoded, repeated);
    }

    // 5. OutputTooSmall edge case on compress_into.
    if let Some(needed) = max_encoded_len(slice.len()) {
        let mut small = vec![0u8; needed.saturating_sub(1).min(64)];
        let _ = compress_into(slice, &mut small, cfg);
    }
}

fn fuzz_crypto_extent(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let key: [u8; KEY_LEN] = cur.next_array();
    let nonce: [u8; NONCE_LEN] = cur.next_array();
    let ctx = ExtentContext {
        inode_id: cur.next_u64(),
        extent_idx: cur.next_u32(),
        generation: cur.next_u64(),
        flags: cur.next_u32(),
    };
    let derived_nonce = derive_nonce(ctx.inode_id, ctx.extent_idx, ctx.generation);
    let derived_aad = derive_aad(ctx.inode_id, ctx.extent_idx, ctx.flags);
    assert_eq!(derived_nonce, ctx.nonce());
    assert_eq!(derived_aad, ctx.aad());

    // 1. Arbitrary-bytes decryption (must never panic).
    let aad_len = (cur.next_u8() as usize) % 48;
    let aad = cur.next_bytes(aad_len);
    let _ = aead_decrypt(&key, &nonce, &aad, raw);
    let _ = decrypt_extent(&key, &ctx, raw);

    // 2. Round-trip encrypt_extent -> decrypt_extent.
    let plaintext = &raw[..raw.len().min(1024)];
    let mut sealed = encrypt_extent(&key, &ctx, plaintext).expect("encrypt_extent failed");
    let opened = decrypt_extent(&key, &ctx, &sealed).expect("decrypt_extent round-trip failed");
    assert_eq!(opened, plaintext);

    // 3. Tamper detection: flip one bit in ciphertext/tag and verify auth failure.
    if !sealed.is_empty() {
        let flip_idx = (cur.next_u16() as usize) % sealed.len();
        sealed[flip_idx] ^= 1u8 << (cur.next_u8() % 8);
        assert_eq!(
            decrypt_extent(&key, &ctx, &sealed),
            Err(CryptoError::AuthenticationFailed)
        );
    }

    // 4. In-place seal/open + failure zeroization.
    let mut buf = plaintext.to_vec();
    let tag = seal_extent_in_place(&key, &ctx, &mut buf).expect("seal_extent_in_place failed");
    let mut bad_tag = tag;
    bad_tag[(cur.next_u8() as usize) % TAG_LEN] ^= 0x80;
    assert!(!ct_eq_tag(&tag, &bad_tag));
    assert!(ct_eq_tag(&tag, &tag));

    let mut tamper_buf = buf.clone();
    assert_eq!(
        open_extent_in_place(&key, &ctx, &mut tamper_buf, &bad_tag),
        Err(CryptoError::AuthenticationFailed)
    );
    assert!(tamper_buf.iter().all(|&b| b == 0));

    open_extent_in_place(&key, &ctx, &mut buf, &tag).expect("open_extent_in_place failed");
    assert_eq!(buf, plaintext);

    // 5. Raw AEAD seal/open with arbitrary AAD + zeroize_bytes.
    if let Ok(mut ct) = aead_encrypt(&key, &nonce, &aad, plaintext) {
        let pt = aead_decrypt(&key, &nonce, &aad, &ct).expect("aead_decrypt round-trip failed");
        assert_eq!(pt, plaintext);
        zeroize_bytes(&mut ct);
    }
    let mut in_place = plaintext.to_vec();
    if let Ok(t) = aead_seal_in_place(&key, &nonce, &aad, &mut in_place) {
        aead_open_in_place(&key, &nonce, &aad, &mut in_place, &t)
            .expect("aead_open_in_place failed");
        assert_eq!(in_place, plaintext);
    }
}

fn fuzz_extent_btree(cur: &mut ByteCursor<'_>) {
    let mut tree = ExtentBTree::new();
    let ops = 1 + (cur.next_u8() as usize % 64);
    let flags_pool = [
        EXTENT_FLAG_NONE,
        EXTENT_FLAG_COMPRESSED,
        EXTENT_FLAG_ENCRYPTED,
        EXTENT_FLAG_UNWRITTEN,
        EXTENT_FLAG_SHARED,
    ];

    for _ in 0..ops {
        match cur.next_u8() % 7 {
            0 | 1 | 2 => {
                // Insert normal, adjacent, overlapping, or edge-case extents.
                let logical = if cur.next_u8() % 16 == 0 {
                    u64::MAX - (cur.next_u8() as u64 % 8)
                } else {
                    cur.next_u8() as u64
                };
                let physical = if cur.next_u8() % 16 == 0 {
                    u64::MAX - (cur.next_u8() as u64 % 8)
                } else {
                    (cur.next_u16() as u64) % 4096
                };
                let count = cur.next_u8() as u64 % 32;
                let flags = flags_pool[(cur.next_u8() as usize) % flags_pool.len()];
                let ext = FileExtent::new(logical, physical, count, flags);
                let _ = ext.validate();
                let _ = (ext.logical_end(), ext.physical_end(), ext.map_block(logical));
                let _ = tree.insert(ext);
            }
            3 => {
                let start = cur.next_u8() as u64;
                let count = cur.next_u8() as u64 % 32;
                let _ = tree.punch_hole(start, count);
            }
            4 => {
                let split_at = cur.next_u8() as u64;
                let _ = tree.split_extent(split_at);
            }
            5 => {
                let new_len = cur.next_u8() as u64;
                let _ = tree.truncate(new_len);
            }
            _ => {
                let blk = cur.next_u8() as u64;
                let _ = tree.lookup(blk);
                let _ = tree.lookup_extent(blk);
                let _ = tree.lookup_range(blk, cur.next_u8() as u64 % 32);
            }
        }
        assert!(tree.verify_invariants().is_ok());
    }

    let stats = tree.fragmentation_stats();
    assert_eq!(stats.extent_count, tree.len());
    assert_eq!(stats.total_blocks, tree.total_blocks());
    let _ = (tree.is_empty(), tree.extents().len());
}

fn fuzz_snapshot_diff(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-bytes decode_send_stream (must never panic).
    let _ = decode_send_stream(raw);
    let empty_base = SnapshotTree::new(1, 1);
    let _ = apply_send_stream(&empty_base, raw);

    // 2. Forge valid header + dual FNV-1a/SHA-256 trailer around arbitrary payload bytes
    //    so libFuzzer reaches deep op-record decoding.
    let payload = &raw[..raw.len().min(512)];
    let base_id = cur.next_u64();
    let target_id = cur.next_u64();
    let target_gen = cur.next_u64();
    let op_count = (cur.next_u8() as u32) % 16;

    let mut forged = Vec::with_capacity(48 + payload.len() + 40);
    forged.extend_from_slice(&SEND_STREAM_MAGIC);
    forged.extend_from_slice(&SEND_STREAM_VERSION.to_le_bytes());
    forged.extend_from_slice(&STREAM_FLAG_INTEGRITY_DUAL.to_le_bytes());
    forged.extend_from_slice(&base_id.to_le_bytes());
    forged.extend_from_slice(&target_id.to_le_bytes());
    forged.extend_from_slice(&target_gen.to_le_bytes());
    forged.extend_from_slice(&op_count.to_le_bytes());
    forged.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    let hdr_fnv = fnv1a_64(&forged);
    forged.extend_from_slice(&hdr_fnv.to_le_bytes());
    forged.extend_from_slice(payload);
    let payload_fnv = fnv1a_64(payload);
    forged.extend_from_slice(&payload_fnv.to_le_bytes());
    let stream_digest = sha256(&forged);
    forged.extend_from_slice(&stream_digest);

    let _ = decode_send_stream(&forged);
    let _ = apply_send_stream(&SnapshotTree::new(base_id, 1), &forged);

    // 3. Structured base -> target diff -> encode -> decode -> apply round-trip.
    let mut base = SnapshotTree::new(10, 1);
    let init_inodes = 1 + (cur.next_u8() as usize % 5);
    for i in 0..init_inodes {
        let id = (i as u64) + 1;
        let kind = match cur.next_u8() % 3 {
            0 => InodeKind::File,
            1 => InodeKind::Directory,
            _ => InodeKind::Symlink,
        };
        let meta = InodeMeta {
            mode: cur.next_u16() as u32,
            uid: cur.next_u8() as u32,
            gid: cur.next_u8() as u32,
            size: cur.next_u16() as u64,
            mtime_ns: cur.next_u32() as u64,
            flags: cur.next_u8() as u32,
        };
        let mut inode = SnapshotInode::new(id, 0, cur.next_name(8), kind, meta);
        let data_len = (cur.next_u8() as usize) % 48;
        let data = cur.next_bytes(data_len);
        let _ = inode.write_extent((cur.next_u8() as u64) % 64, &data);
        let _ = inode.allocated_bytes();
        let _ = base.insert_inode(inode);
    }

    let mut target = base.clone();
    target.snapshot_id = 11;
    target.generation = 2;

    let mutations = 1 + (cur.next_u8() as usize % 12);
    for _ in 0..mutations {
        let id = 1 + (cur.next_u8() as u64 % 8);
        match cur.next_u8() % 6 {
            0 => {
                let kind = match cur.next_u8() % 3 {
                    0 => InodeKind::File,
                    1 => InodeKind::Directory,
                    _ => InodeKind::Symlink,
                };
                let meta = InodeMeta {
                    mode: cur.next_u16() as u32,
                    uid: cur.next_u8() as u32,
                    gid: cur.next_u8() as u32,
                    size: cur.next_u16() as u64,
                    mtime_ns: cur.next_u32() as u64,
                    flags: cur.next_u8() as u32,
                };
                let _ = target.insert_inode(SnapshotInode::new(id, 0, cur.next_name(8), kind, meta));
            }
            1 => {
                let _ = target.remove_inode(id);
            }
            2 => {
                let _ = target.rename_inode(id, cur.next_u8() as u64 % 4, cur.next_name(8));
            }
            3 => {
                let len = (cur.next_u8() as usize) % 48;
                let data = cur.next_bytes(len);
                let _ = target.write_extent(id, (cur.next_u8() as u64) % 96, &data);
            }
            4 => {
                let _ = target.punch_hole(
                    id,
                    (cur.next_u8() as u64) % 96,
                    (cur.next_u8() as u64) % 32,
                );
            }
            _ => {
                let meta = InodeMeta {
                    mode: cur.next_u16() as u32,
                    uid: cur.next_u8() as u32,
                    gid: cur.next_u8() as u32,
                    size: cur.next_u16() as u64,
                    mtime_ns: cur.next_u32() as u64,
                    flags: cur.next_u8() as u32,
                };
                let _ = target.set_meta(id, meta);
            }
        }
    }

    let ops = diff_snapshots(&base, &target);
    if let Ok(stream) = encode_send_stream(base.snapshot_id, target.snapshot_id, target.generation, &ops) {
        let decoded = decode_send_stream(&stream).expect("encoded send stream must decode");
        assert_eq!(decoded.ops.len(), ops.len());
        let applied = apply_send_stream(&base, &stream).expect("send stream must apply cleanly");
        assert_eq!(applied.tree_sha256(), target.tree_sha256());

        // Mismatched base snapshot must fail cleanly without panicking.
        let wrong_base = SnapshotTree::new(999, 1);
        assert!(apply_send_stream(&wrong_base, &stream).is_err());
    }
}

fn fuzz_quota_guard(cur: &mut ByteCursor<'_>) {
    let mut guard = if cur.next_bool() {
        QuotaGuard::with_global_hard_bytes((cur.next_u16() as u64) * 64)
    } else {
        QuotaGuard::new()
    };

    let mut now_ms = cur.next_u32() as u64;
    let mut active_res: Vec<u64> = Vec::new();

    // Register 1..=4 principals (including potentially invalid limits).
    let count = 1 + (cur.next_u8() as usize % 4);
    for idx in 0..count {
        let p = (idx as u64) + 1;
        let soft = (cur.next_u16() as u64) * 16;
        let hard = (cur.next_u16() as u64) * 16;
        let limits = QuotaLimits {
            soft_bytes: soft,
            hard_bytes: hard,
            max_inodes: (cur.next_u8() as u64) % 64,
            max_iops_burst: (cur.next_u8() as u32) % 32,
        };
        let _ = limits.validate();
        let _ = guard.register_principal_with_rate(
            p,
            limits,
            (cur.next_u8() as u32) % 32,
            now_ms,
        );
        // Ensure valid registration for principal 1 so later ops hit active state.
        if p == 1 && guard.limits(p).is_none() {
            let _ = guard.register_principal(
                p,
                QuotaLimits {
                    soft_bytes: 512,
                    hard_bytes: 2048,
                    max_inodes: 32,
                    max_iops_burst: 16,
                },
                now_ms,
            );
        }
    }

    let ops = 1 + (cur.next_u8() as usize % 40);
    for _ in 0..ops {
        let p = 1 + (cur.next_u8() as u64 % 5);
        if cur.next_bool() {
            now_ms = now_ms.saturating_add(cur.next_u16() as u64);
        } else {
            now_ms = now_ms.saturating_sub(cur.next_u8() as u64);
        }
        match cur.next_u8() % 7 {
            0 | 1 => {
                let bytes = (cur.next_u16() as u64) % 2048;
                let inodes = (cur.next_u8() as u64) % 8;
                let iops = (cur.next_u8() as u32) % 8;
                let res = if cur.next_bool() {
                    guard.reserve(p, bytes, inodes, now_ms)
                } else {
                    guard.reserve_with_iops(p, bytes, inodes, iops, now_ms)
                };
                if let Ok(outcome) = res {
                    let _ = outcome.decision.is_allowed();
                    if let Some(r) = outcome.reservation {
                        active_res.push(r.id);
                    }
                }
            }
            2 => {
                let res_id = if !active_res.is_empty() && cur.next_bool() {
                    let idx = (cur.next_u8() as usize) % active_res.len();
                    active_res.swap_remove(idx)
                } else {
                    cur.next_u16() as u64
                };
                if cur.next_bool() {
                    let _ = guard.commit_full(res_id);
                } else {
                    let _ = guard.commit(
                        res_id,
                        (cur.next_u16() as u64) % 2048,
                        (cur.next_u16() as u64) % 2048,
                        (cur.next_u8() as u64) % 8,
                    );
                }
            }
            3 => {
                let res_id = if !active_res.is_empty() && cur.next_bool() {
                    let idx = (cur.next_u8() as usize) % active_res.len();
                    active_res.swap_remove(idx)
                } else {
                    cur.next_u16() as u64
                };
                let _ = guard.rollback(res_id);
            }
            4 => {
                let _ = guard.release(
                    p,
                    (cur.next_u16() as u64) % 2048,
                    (cur.next_u8() as u64) % 8,
                );
            }
            5 => {
                let soft = (cur.next_u16() as u64) * 8;
                let hard = soft.saturating_add((cur.next_u16() as u64) * 8);
                let _ = guard.update_limits(
                    p,
                    QuotaLimits {
                        soft_bytes: soft,
                        hard_bytes: hard,
                        max_inodes: (cur.next_u8() as u64) % 64,
                        max_iops_burst: (cur.next_u8() as u32) % 32,
                    },
                    (cur.next_u8() as u32) % 32,
                    now_ms,
                );
            }
            _ => {
                let _ = guard.available_iops_tokens(p, now_ms);
                let _ = guard.global_bytes();
                if let Some(u) = guard.usage(p) {
                    let _ = (
                        u.effective_bytes(),
                        u.effective_inodes(),
                        u.write_amplification_x100(),
                    );
                }
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 6 {
        0 => fuzz_compress(data, &mut cur),
        1 => fuzz_crypto_extent(data, &mut cur),
        2 => fuzz_extent_btree(&mut cur),
        3 => fuzz_snapshot_diff(data, &mut cur),
        4 => fuzz_quota_guard(&mut cur),
        _ => {
            fuzz_compress(data, &mut cur);
            fuzz_crypto_extent(data, &mut cur);
            fuzz_extent_btree(&mut cur);
            fuzz_snapshot_diff(data, &mut cur);
            fuzz_quota_guard(&mut cur);
        }
    }
});
