// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../apps/store/src/delta_patch.rs"]
mod delta_patch;

#[allow(dead_code)]
#[path = "../../apps/store/src/sig_verify.rs"]
mod sig_verify;

#[allow(dead_code)]
#[path = "../../servers/sexusb/src/hid_descriptor.rs"]
mod hid_descriptor;

use delta_patch::{
    apply_delta_bounded, apply_delta_bytes, compute_delta, sha256, DeltaHeader, DeltaPatch,
    DELTA_FORMAT_VERSION, DELTA_MAGIC,
};
use hid_descriptor::{
    extract_field_value, parse_hid_report_descriptor, HidField, ItemFlags, ReportKind,
};
use sig_verify::{
    compute_signature_tag, verify_signature_tag, ManifestSignature, PackageManifest, ReleaseKey,
    SignedManifest, TrustStore,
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

    fn next_array<const N: usize>(&mut self) -> [u8; N] {
        let mut arr = [0u8; N];
        for b in &mut arr {
            *b = self.next_u8();
        }
        arr
    }

    fn next_ident(&mut self, max_len: usize) -> String {
        let len = 1 + ((self.next_u8() as usize) % max_len.max(1));
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            let ch = match b % 28 {
                0..=25 => (b'a' + (b % 26)) as char,
                26 => '-',
                _ => '.',
            };
            s.push(ch);
        }
        s
    }
}

fn fuzz_delta_patch(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Raw arbitrary-byte header & patch decoding (must never panic).
    let _ = DeltaHeader::decode(raw);
    let _ = DeltaPatch::decode(raw);

    let split = (cur.next_u16() as usize) % (raw.len().min(1024) + 1);
    let source = &raw[..split.min(raw.len())];
    let target = &raw[split.min(raw.len())..raw.len().min(split.saturating_add(1024))];

    // Arbitrary bytes treated as encoded SXDP patch against `source`.
    let _ = apply_delta_bytes(source, raw, 4096);

    // 2. Forge a valid SXDP header matching `source` with arbitrary op-stream tail
    //    so libFuzzer penetrates LEB128 varint + Copy/Add/Insert execution.
    let target_size_hint = (cur.next_u16() as u64) % 2048;
    let forged_hdr = DeltaHeader {
        magic: DELTA_MAGIC,
        version: DELTA_FORMAT_VERSION,
        source_sha256: sha256(source),
        target_sha256: sha256(target),
        source_size: source.len() as u64,
        target_size: target_size_hint,
    };
    let tail = &raw[..raw.len().min(512)];
    let mut forged = Vec::with_capacity(delta_patch::DELTA_HEADER_BYTES + tail.len());
    forged_hdr.encode(&mut forged);
    forged.extend_from_slice(tail);
    if let Ok(patch) = DeltaPatch::decode(&forged) {
        let _ = apply_delta_bounded(source, &patch, 4096);
    }

    // 3. Structured compute_delta -> encode -> decode -> apply_delta_bytes round-trip.
    let patch = compute_delta(source, target);
    let encoded = patch.encode();
    let decoded = DeltaPatch::decode(&encoded).expect("valid encoded SXDP patch must decode");
    assert_eq!(decoded, patch);

    let artifact = apply_delta_bytes(source, &encoded, 4096)
        .expect("valid SXDP patch must reconstruct target cleanly");
    assert_eq!(artifact.bytes, target);
    assert_eq!(artifact.target_sha256, sha256(target));

    let stats = patch.stats();
    assert!(stats.savings_percent() <= 100);

    // 4. Tamper check: flipping a bit in non-empty source must fail SHA-256 verification.
    if !source.is_empty() {
        let mut bad_source = source.to_vec();
        let idx = (cur.next_u16() as usize) % bad_source.len();
        bad_source[idx] ^= 1u8 << (cur.next_u8() % 8);
        assert!(apply_delta_bytes(&bad_source, &encoded, 4096).is_err());
    }
}

fn fuzz_sig_verify(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let threshold = (cur.next_u8() as usize) % 4;
    let min_epoch = (cur.next_u16() as u64) % 50;
    let mut store = match TrustStore::new(threshold, min_epoch) {
        Ok(s) => s,
        Err(_) => {
            // Threshold == 0 rejected cleanly; fall back to threshold 2 for deeper fuzzing.
            TrustStore::new(2, min_epoch).expect("threshold 2 must succeed")
        }
    };

    // 1. Register 1..=4 release keys with varied expiry epochs.
    let key_count = 1 + ((cur.next_u8() as usize) % 4);
    let mut keys: Vec<ReleaseKey> = Vec::with_capacity(key_count);
    for i in 0..key_count {
        let key_id = format!("rel-k{}", i);
        let pubkey: [u8; 32] = cur.next_array();
        let expires = if cur.next_bool() {
            Some(min_epoch.saturating_add((cur.next_u8() as u64) % 60))
        } else {
            None
        };
        let key = ReleaseKey::active(key_id, pubkey, 1, expires);
        let _ = store.add_key(key.clone());
        keys.push(key);
    }

    // 2. Apply fuzzed key-lifecycle mutations (revoke / expire / rotate).
    let mut_ops = (cur.next_u8() as usize) % 4;
    for step in 0..mut_ops {
        let idx = (cur.next_u8() as usize) % keys.len();
        let target_id = keys[idx].key_id.clone();
        match cur.next_u8() % 3 {
            0 => {
                let _ = store.revoke_key(&target_id);
            }
            1 => {
                let _ = store.expire_key(&target_id);
            }
            _ => {
                let new_key = ReleaseKey::active(
                    format!("rot-{}", step),
                    cur.next_array(),
                    min_epoch,
                    None,
                );
                if store
                    .rotate_key(&target_id, new_key.clone(), cur.next_bool())
                    .is_ok()
                {
                    keys.push(new_key);
                }
            }
        }
    }

    // 3. Build and verify multiple SXMF manifests (valid, tampered, duplicate, rollback).
    let rounds = 1 + ((cur.next_u8() as usize) % 6);
    for _ in 0..rounds {
        let pkg = cur.next_ident(8);
        let ver = cur.next_ident(6);
        let epoch = (cur.next_u16() as u64) % 80;
        let current_epoch = (cur.next_u16() as u64) % 80;

        let manifest = PackageManifest {
            package: pkg.clone(),
            version: ver,
            security_epoch: epoch,
            artifact_sha256: sha256(&raw[..raw.len().min(64)]),
            artifact_size: cur.next_u32() as u64,
            delta_source_sha256: if cur.next_bool() {
                Some(cur.next_array())
            } else {
                None
            },
        };
        let canonical = manifest.canonical_bytes();
        assert!(canonical.starts_with(sig_verify::MANIFEST_DOMAIN_PREFIX));
        let digest = manifest.canonical_digest();

        let sig_count = (cur.next_u8() as usize) % 5;
        let mut sigs = Vec::with_capacity(sig_count);
        for _ in 0..sig_count {
            let k = &keys[(cur.next_u8() as usize) % keys.len()];
            let mut tag = compute_signature_tag(&k.key_id, &k.public_key, &digest);
            assert!(verify_signature_tag(&k.key_id, &k.public_key, &digest, &tag));
            if cur.next_u8() % 5 == 0 {
                tag[(cur.next_u8() as usize) % 64] ^= 0x01;
            }
            let key_id = if cur.next_u8() % 7 == 0 {
                cur.next_ident(6)
            } else {
                k.key_id.clone()
            };
            sigs.push(ManifestSignature {
                key_id,
                signature: tag,
            });
        }

        let mut signed = SignedManifest::new(manifest, sigs);
        if cur.next_u8() % 6 == 0 {
            signed.claimed_digest[(cur.next_u8() as usize) % 32] ^= 0x80;
        }

        let _ = store.verify_manifest(&signed, current_epoch);
        if let Ok(receipt) = store.verify_and_stage_hotswap(&signed, current_epoch) {
            assert_eq!(store.package_epoch(&pkg), Some(receipt.security_epoch));
            if cur.next_bool() {
                store.rollback_staged_hotswap(&receipt);
            }
        }
        let _ = (
            store.threshold(),
            store.min_security_epoch(),
            store.active_key_count(current_epoch),
        );
    }
}

fn fuzz_usb_hid(raw: &[u8], cur: &mut ByteCursor<'_>) {
    // 1. Parse arbitrary raw bytes as a USB HID 1.11 Report Descriptor (must never panic).
    if let Ok(layout) = parse_hid_report_descriptor(raw) {
        let _ = (
            layout.field_count(),
            layout.uses_report_ids,
            layout.application_usage_page,
            layout.application_usage,
        );
        for kind in [ReportKind::Input, ReportKind::Output, ReportKind::Feature] {
            let _ = layout.report_bit_len(kind, 0);
            let _ = layout.report_byte_len(kind, 0);
            let rid = cur.next_u8();
            let _ = layout.report_bit_len(kind, rid);
            let _ = layout.report_byte_len(kind, rid);
        }

        // Exercise extract_field_value on every parsed field with fuzzed report slices.
        let report_len = (cur.next_u8() as usize) % 64;
        let report = &raw[..raw.len().min(report_len)];
        for field in layout.fields() {
            let _ = field.is_signed();
            let _ = (
                field.flags.is_constant(),
                field.flags.is_variable(),
                field.flags.is_relative(),
                field.flags.is_wrap(),
                field.flags.has_null_state(),
            );
            let _ = layout.find_field(field.kind, field.report_id, field.usage_page, field.usage);
            let _ = extract_field_value(report, field, false);
            let _ = extract_field_value(report, field, true);

            // Also test with a report prefixed with the matching report_id.
            let mut prefixed = Vec::with_capacity(1 + report.len());
            prefixed.push(field.report_id);
            prefixed.extend_from_slice(report);
            let _ = extract_field_value(&prefixed, field, true);
        }
    }

    // 2. Also slice off a prefix as descriptor and suffix as report for varied inputs.
    if raw.len() > 2 {
        let split = 1 + ((cur.next_u16() as usize) % (raw.len() - 1));
        let (desc_slice, rep_slice) = raw.split_at(split);
        if let Ok(layout) = parse_hid_report_descriptor(desc_slice) {
            for field in layout.fields() {
                let _ = extract_field_value(rep_slice, field, layout.uses_report_ids);
            }
        }
    }

    // 3. Synthetic arbitrary HidField geometry fuzzing for extract_field_value.
    let synth_field = HidField {
        kind: match cur.next_u8() % 3 {
            0 => ReportKind::Input,
            1 => ReportKind::Output,
            _ => ReportKind::Feature,
        },
        report_id: cur.next_u8(),
        usage_page: cur.next_u16(),
        usage: cur.next_u32(),
        usage_min: cur.next_u32(),
        usage_max: cur.next_u32(),
        bit_offset: cur.next_u16(),
        bit_size: cur.next_u8(),
        logical_min: cur.next_u32() as i32,
        logical_max: cur.next_u32() as i32,
        flags: ItemFlags::new(cur.next_u32()),
        collection_depth: cur.next_u8(),
        app_usage_page: cur.next_u16(),
        app_usage: cur.next_u16(),
    };
    let _ = extract_field_value(raw, &synth_field, cur.next_bool());
    let _ = extract_field_value(&[], &synth_field, true);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 4 {
        0 => fuzz_delta_patch(data, &mut cur),
        1 => fuzz_sig_verify(data, &mut cur),
        2 => fuzz_usb_hid(data, &mut cur),
        _ => {
            fuzz_delta_patch(data, &mut cur);
            fuzz_sig_verify(data, &mut cur);
            fuzz_usb_hid(data, &mut cur);
        }
    }
});
