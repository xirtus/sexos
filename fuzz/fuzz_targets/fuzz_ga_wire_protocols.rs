// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use libfuzzer_sys::fuzz_target;

// ---------------------------------------------------------------------------
// Wave 40 L10: Cross-Protocol GA Wire Fuzzing
//   - SXTP     (apps/kaleidoscope/src/x9_tab_teleport.rs)
//   - SXTH     (apps/brootlite/src/theater_handoff.rs)
//   - SXCD     (apps/spindle/src/crash_dump_analyzer.rs)
//   - SEXAIR01 (crates/sex-pkg/src/registry_mirror.rs)
// ---------------------------------------------------------------------------

#[allow(dead_code, unused_imports)]
#[path = "../../apps/kaleidoscope/src/x9_tab_teleport.rs"]
mod x9_tab_teleport;

#[allow(dead_code, unused_imports)]
#[path = "../../apps/brootlite/src/theater_handoff.rs"]
mod theater_handoff;

#[allow(dead_code, unused_imports)]
#[path = "../../apps/spindle/src/crash_dump_analyzer.rs"]
mod crash_dump_analyzer;

#[allow(dead_code, unused_imports)]
#[path = "../../crates/sex-pkg/src/registry_mirror.rs"]
mod registry_mirror;

use crash_dump_analyzer::{
    classify_x86_64_fault, sanitize_crash_report, walk_frame_pointers, CrashDump, CrashDumpError,
    ModuleSymbol, StackFrame, X86_64RegisterFrame, VECTOR_DIVIDE_ERROR, VECTOR_GENERAL_PROTECTION,
    VECTOR_KERNEL_PANIC, VECTOR_PAGE_FAULT,
};
use registry_mirror::{
    sha256 as pkg_sha256, AirGapBundle, AirGapError, LockedPackage, ResolvedLockfile, SemVer,
};
use theater_handoff::{
    AudioChannelLayout, ChapterMarker, CollarCapabilityToken, HandoffError, StreamSourceKind,
    SubtitleFormatKind, SubtitleTrackRef, TheaterCapabilities, TheaterLaunchPacket,
    COLLAR_CAP_HDR10_OUT, COLLAR_CAP_SWARM_STREAM, COLLAR_CAP_THEATER_LAUNCH,
};
use x9_tab_teleport::{
    decode_teleport_packet, encode_teleport_packet, FormDraftEntry, FormFieldKind,
    RemoteGpuStreamConfig, SameSitePolicy, TabStateSnapshot, TabTeleportCoordinator,
    TeleportCookie, TeleportError, TeleportExportOptions, TrustedPeerNode, WebGpuOffloadMode,
    SXTP_DIGEST_BYTES,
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

    fn remaining(&self) -> &'a [u8] {
        &self.data[self.pos..]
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

    fn next_ascii(&mut self, max_len: usize, fallback: &str) -> String {
        let raw = self.next_bytes(max_len);
        if raw.is_empty() {
            return String::from(fallback);
        }
        let mut s = String::with_capacity(raw.len());
        for &b in raw {
            let ch = (b'a' + (b % 26)) as char;
            s.push(ch);
        }
        s
    }
}

/// Apply fuzzed byte mutations to a wire buffer.
fn apply_mutations(buf: &mut [u8], mutations: &[u8]) {
    if buf.is_empty() {
        return;
    }
    for (i, &m) in mutations.iter().enumerate() {
        let idx = (usize::from(m) + i * 13) % buf.len();
        buf[idx] ^= m | 1;
    }
}

/// Cross-protocol confusion: feed identical raw bytes into all 4 GA wire decoders.
fn fuzz_cross_protocol_raw(raw: &[u8]) {
    let _ = decode_teleport_packet(raw);
    let _ = TheaterLaunchPacket::decode(raw);
    let _ = CrashDump::decode(raw);
    let _ = AirGapBundle::from_bytes(raw);
}

/// Mode 0: `SXTP` v1 (X9 Tab Teleportation) adversarial wire & Collar policy fuzzing.
fn fuzz_sxtp_wire(c: &mut ByteCursor<'_>) {
    let raw = c.remaining();
    let _ = decode_teleport_packet(raw);

    let local_id = TrustedPeerNode::peer_id_from_u64(0x1111_2222);
    let peer_id = TrustedPeerNode::peer_id_from_u64(0x3333_4444);
    let local_key = [0x42u8; 32];
    let peer_key = [0x77u8; 32];

    let attested = c.next_bool();
    let include_enc = c.next_bool();
    let remote_gpu = c.next_bool();

    let mut tx_coord = TabTeleportCoordinator::new(local_id, local_key);
    let mut rx_coord = TabTeleportCoordinator::new(peer_id, peer_key);

    let peer_for_tx = TrustedPeerNode {
        peer_id,
        display_name: String::from("peer-beta"),
        sxp9_endpoint: String::from("sxp9://10.9.0.2:9443"),
        collar_trusted: true,
        mutually_attested: attested,
        attestation_fingerprint: peer_key,
        consent_granted: true,
        gpu_offload_capable: true,
        max_remote_refresh_hz: 240,
        max_bandwidth_kbps: 80_000,
    };
    let peer_for_rx = TrustedPeerNode {
        peer_id: local_id,
        display_name: String::from("peer-alpha"),
        sxp9_endpoint: String::from("sxp9://10.9.0.1:9443"),
        collar_trusted: true,
        mutually_attested: attested,
        attestation_fingerprint: local_key,
        consent_granted: true,
        gpu_offload_capable: true,
        max_remote_refresh_hz: 240,
        max_bandwidth_kbps: 80_000,
    };
    tx_coord.graft_peer(peer_for_tx);
    rx_coord.graft_peer(peer_for_rx);

    let origin = c.next_ascii(24, "https://sexos.org");
    let current_url = c.next_ascii(32, "https://sexos.org/ga");
    let snap = TabStateSnapshot {
        tab_id: u64::from(c.next_u16()).max(1),
        origin: origin.clone(),
        current_url: current_url.clone(),
        history_stack: alloc::vec![origin, current_url],
        history_index: u32::from(c.next_u8() % 2),
        scroll_x: f32::from(c.next_u16()),
        scroll_y: f32::from(c.next_u16()),
        form_draft_snapshot: alloc::vec![
            FormDraftEntry {
                field_name: String::from("note"),
                kind: FormFieldKind::Text,
                value: c.next_ascii(24, "hello"),
            },
            FormDraftEntry {
                field_name: String::from("secret_pw"),
                kind: FormFieldKind::Password,
                value: String::from("hunter2-never-plaintext"),
            },
        ],
        cookies: alloc::vec![
            TeleportCookie {
                name: String::from("theme"),
                value: String::from("dark"),
                domain: String::from("sexos.org"),
                path: String::from("/"),
                http_only: false,
                secure: true,
                same_site: SameSitePolicy::Lax,
            },
            TeleportCookie {
                name: String::from("sid"),
                value: String::from("httponly-secret"),
                domain: String::from("sexos.org"),
                path: String::from("/"),
                http_only: true,
                secure: true,
                same_site: SameSitePolicy::Strict,
            },
        ],
        media_pts_us: if c.next_bool() {
            Some(c.next_u64())
        } else {
            None
        },
        media_playing: c.next_bool(),
        webgpu_offload_mode: if remote_gpu {
            WebGpuOffloadMode::RemoteGpuStream240Hz
        } else {
            WebGpuOffloadMode::Local
        },
    };

    let opts = TeleportExportOptions {
        include_encrypted_session: include_enc,
        webgpu_offload_mode: snap.webgpu_offload_mode,
        offload_config: RemoteGpuStreamConfig {
            target_refresh_hz: match c.next_u8() % 3 {
                0 => 60,
                1 => 120,
                _ => 240,
            },
            width: 1920,
            height: 1080,
            bandwidth_cap_kbps: 40_000,
        },
    };

    match tx_coord.export_tab_packet(&peer_id, &snap, opts) {
        Ok(wire) => {
            let decoded = decode_teleport_packet(&wire).expect("valid SXTP packet must decode");
            // Invariant: Password drafts and HttpOnly cookies must NEVER leak in plaintext lists.
            assert!(
                !decoded
                    .form_draft_snapshot
                    .iter()
                    .any(|d| d.kind == FormFieldKind::Password),
                "Password draft leaked into SXTP plaintext list"
            );
            assert!(
                !decoded.cookies.iter().any(|ck| ck.http_only),
                "HttpOnly cookie leaked into SXTP plaintext list"
            );

            // Round-trip re-encode must be byte-for-byte identical.
            let reencoded = encode_teleport_packet(&decoded).expect("re-encode must succeed");
            assert_eq!(wire, reencoded);

            // Import once succeeds; replaying the exact same wire packet must fail closed.
            let imported = rx_coord.import_tab_packet(&local_id, &wire, 1000);
            assert!(imported.is_ok(), "fresh SXTP packet must import cleanly");
            let replay = rx_coord.import_tab_packet(&local_id, &wire, 1001);
            assert!(
                matches!(replay, Err(TeleportError::ReplayDetected { .. })),
                "replayed SXTP packet must be rejected"
            );

            // 1. Corrupt bytes WITHOUT fixing SHA-256 -> must fail digest/magic/version.
            let mutations = c.next_bytes(24);
            let mut tampered = wire.clone();
            apply_mutations(&mut tampered, mutations);
            if tampered != wire {
                assert!(
                    decode_teleport_packet(&tampered).is_err(),
                    "tampered SXTP packet without recomputed digest must fail"
                );
            }

            // 2. Mutate payload AND re-sign SHA-256 trailer to reach deep field validation.
            if wire.len() > SXTP_DIGEST_BYTES + 5 {
                let mut deep = wire.clone();
                let body_len = deep.len() - SXTP_DIGEST_BYTES;
                apply_mutations(&mut deep[5..body_len], mutations);
                let new_digest = pkg_sha256(&deep[..body_len]);
                deep[body_len..].copy_from_slice(&new_digest);
                let _ = decode_teleport_packet(&deep);
            }

            // 3. Truncation & trailing byte rejection.
            let trunc = usize::from(c.next_u16()) % wire.len();
            assert!(decode_teleport_packet(&wire[..trunc]).is_err());
            let mut extra = wire;
            extra.push(c.next_u8());
            assert!(decode_teleport_packet(&extra).is_err());
        }
        Err(TeleportError::UnattestedPeerForSensitiveSession) => {
            assert!(include_enc && !attested);
        }
        Err(_) => {}
    }
}

/// Mode 1: `SXTH` v1 (Brootlite <-> Qupid Theater Handoff) adversarial wire fuzzing.
fn fuzz_sxth_wire(c: &mut ByteCursor<'_>) {
    let raw = c.remaining();
    let _ = TheaterLaunchPacket::decode(raw);

    let secret = [0x9Au8; 32];
    let source_kind = match c.next_u8() % 3 {
        0 => StreamSourceKind::DirectUrl,
        1 => StreamSourceKind::SwarmHandle,
        _ => StreamSourceKind::LocalMedia,
    };
    let audio_channels = match c.next_u8() % 5 {
        0 => AudioChannelLayout::Mono,
        1 => AudioChannelLayout::Stereo20,
        2 => AudioChannelLayout::Surround51,
        3 => AudioChannelLayout::Surround71,
        _ => AudioChannelLayout::SpatialAtmos,
    };
    let sub_fmt = match c.next_u8() % 5 {
        0 => SubtitleFormatKind::Srt,
        1 => SubtitleFormatKind::WebVtt,
        2 => SubtitleFormatKind::Ass,
        3 => SubtitleFormatKind::Ssa,
        _ => SubtitleFormatKind::Pgs,
    };

    let media_id = c.next_ascii(16, "movie-4k60");
    let source = c.next_ascii(24, "https://cdn.sexos.org/a.m3u8");
    let title = c.next_ascii(20, "SexOS Theater");
    let hdr10 = c.next_bool();
    let scope = COLLAR_CAP_THEATER_LAUNCH
        | if source_kind == StreamSourceKind::SwarmHandle {
            COLLAR_CAP_SWARM_STREAM
        } else {
            0
        }
        | if hdr10 { COLLAR_CAP_HDR10_OUT } else { 0 };

    let token = CollarCapabilityToken::mint(
        &secret,
        u64::from(c.next_u16()).max(1),
        scope,
        10_000_000,
        "brootlite.collar",
        &media_id,
        &source,
    );

    let start_pts = u64::from(c.next_u32());
    let end_pts = start_pts.saturating_add(u64::from(c.next_u16()));

    let pkt = TheaterLaunchPacket {
        media_id: media_id.clone(),
        source_kind,
        source: source.clone(),
        title,
        resume_pts_us: u64::from(c.next_u32()),
        duration_us: u64::from(c.next_u32()).saturating_add(1_000_000),
        issued_at_us: 1_000_000,
        capabilities: TheaterCapabilities {
            hdr10,
            prefer_4k60: c.next_bool(),
            theater_fullscreen: c.next_bool(),
            pip_allowed: c.next_bool(),
            audio_passthrough: c.next_bool(),
            audio_channels,
            max_fps: if c.next_bool() { 60 } else { 120 },
        },
        subtitles: alloc::vec![SubtitleTrackRef {
            language: String::from("en"),
            label: String::from("English"),
            format: sub_fmt,
            offset_ms: i32::from(c.next_u16() as i16),
            forced: c.next_bool(),
            uri: String::from("embedded:0"),
        }],
        chapters: alloc::vec![ChapterMarker {
            start_pts_us: start_pts,
            end_pts_us: end_pts,
            title: String::from("Opening"),
        }],
        collar_token: token,
    };

    let wire = pkt.encode().expect("valid SXTH packet must encode");
    let decoded = TheaterLaunchPacket::decode(&wire).expect("valid SXTH packet must decode");
    assert_eq!(pkt, decoded);
    assert_eq!(
        decoded
            .collar_token
            .verify(&secret, &decoded.media_id, &decoded.source, 5_000_000, decoded.required_collar_scope()),
        Ok(())
    );

    // 1. Tamper without recomputing CRC-32 -> must fail.
    let mutations = c.next_bytes(24);
    let mut tampered = wire.clone();
    apply_mutations(&mut tampered, mutations);
    if tampered != wire {
        assert!(
            TheaterLaunchPacket::decode(&tampered).is_err(),
            "tampered SXTH packet must fail checksum or header validation"
        );
    }

    // 2. Mutate body AND patch IEEE CRC-32 to reach deep structural parser paths.
    if wire.len() > 8 {
        let mut deep = wire.clone();
        let body_len = deep.len() - 4;
        apply_mutations(&mut deep[4..body_len], mutations);
        let crc = crc32fast::hash(&deep[..body_len]);
        deep[body_len..].copy_from_slice(&crc.to_le_bytes());
        let _ = TheaterLaunchPacket::decode(&deep);
    }

    // 3. Truncation check.
    let trunc = usize::from(c.next_u16()) % wire.len();
    assert!(matches!(
        TheaterLaunchPacket::decode(&wire[..trunc]),
        Err(HandoffError::TruncatedPacket | HandoffError::ChecksumMismatch { .. })
    ));
}

/// Mode 2: `SXCD` v1 (Spindle Crash Dump Analyzer) adversarial wire & privacy fuzzing.
fn fuzz_sxcd_wire(c: &mut ByteCursor<'_>) {
    let raw = c.remaining();
    let _ = CrashDump::decode(raw);

    let vector = match c.next_u8() % 5 {
        0 => VECTOR_DIVIDE_ERROR,
        1 => VECTOR_GENERAL_PROTECTION,
        2 => VECTOR_PAGE_FAULT,
        3 => VECTOR_KERNEL_PANIC,
        _ => c.next_u8(),
    };
    let regs = X86_64RegisterFrame {
        rip: c.next_u64(),
        rsp: c.next_u64(),
        rbp: c.next_u64(),
        cr2: c.next_u64(),
        error_code: c.next_u64(),
        pkru: c.next_u32(),
        rflags: c.next_u64(),
    };
    let _ = classify_x86_64_fault(vector, &regs, 0x7FFF_0000, 0x7FFF_1000);

    // Bounded frame-pointer walker must never exceed MAX_FRAMES (64) even with cyclic memory.
    let walked = walk_frame_pointers(regs.rip, regs.rbp, regs.rsp, |addr| {
        Some(addr.wrapping_add(16))
    });
    assert!(walked.len() <= crash_dump_analyzer::MAX_FRAMES);

    let raw_stack = c.next_bytes(48).to_vec();
    let mut dump = CrashDump {
        pid: c.next_u32(),
        pd_id: c.next_u32(),
        organ_name: c.next_ascii(20, "sexdisplay"),
        is_kernel: c.next_bool(),
        vector,
        timestamp_ns: c.next_u64(),
        stack_guard_low: 0x7FFF_0000,
        stack_guard_high: 0x7FFF_1000,
        registers: regs,
        frames: alloc::vec![StackFrame::raw(0x4010_0020, 0x7FFF_8000, 0x7FFF_7FE0)],
        symbols: alloc::vec![ModuleSymbol {
            module_name: String::from("sexdisplay"),
            symbol_name: String::from("present_frame"),
            base_addr: 0x4010_0000,
            size: 0x1000,
        }],
        raw_stack_bytes: raw_stack.clone(),
        diagnostic_note: String::from("fault in /home/alice/key Bearer secret_tok_999"),
    };
    dump.symbolize_frames();

    let report = sanitize_crash_report(&dump);
    assert_eq!(report.raw_stack_bytes_stripped, raw_stack.len());
    assert!(!report.sanitized_note.contains("/home/alice/"));
    assert!(!report.sanitized_note.contains("secret_tok_999"));
    let _ = report.format_report();

    let wire = dump.encode().expect("valid SXCD dump must encode");
    let decoded = CrashDump::decode(&wire).expect("valid SXCD dump must decode");
    assert_eq!(dump, decoded);

    // 1. Tamper without recomputing CRC-32 -> must fail.
    let mutations = c.next_bytes(24);
    let mut tampered = wire.clone();
    apply_mutations(&mut tampered, mutations);
    if tampered != wire {
        assert!(
            CrashDump::decode(&tampered).is_err(),
            "tampered SXCD dump must fail CRC-32 or header validation"
        );
    }

    // 2. Mutate body AND patch IEEE CRC-32 to reach deep SXCD parser paths.
    if wire.len() > 10 {
        let mut deep = wire.clone();
        let body_len = deep.len() - 4;
        apply_mutations(&mut deep[6..body_len], mutations);
        let crc = crc32fast::hash(&deep[..body_len]);
        deep[body_len..].copy_from_slice(&crc.to_le_bytes());
        let _ = CrashDump::decode(&deep);
    }

    // 3. Truncation check.
    let trunc = usize::from(c.next_u16()) % wire.len();
    assert!(matches!(
        CrashDump::decode(&wire[..trunc]),
        Err(CrashDumpError::UnexpectedEof | CrashDumpError::ChecksumMismatch { .. })
    ));
}

/// Mode 3: `SEXAIR01` (sex-pkg AirGapBundle) adversarial wire & tamper fuzzing.
fn fuzz_sexair01_wire(c: &mut ByteCursor<'_>) {
    let raw = c.remaining();
    let _ = AirGapBundle::from_bytes(raw);

    let pkg_name = c.next_ascii(16, "silk-shell");
    let blob_payload = c.next_bytes(64).to_vec();
    let digest = pkg_sha256(&blob_payload);
    let ver = SemVer::new(
        u32::from(c.next_u8() % 5),
        u32::from(c.next_u8() % 10),
        u32::from(c.next_u8() % 20),
    );

    let lockfile = ResolvedLockfile::from_packages(alloc::vec![LockedPackage {
        name: pkg_name.clone(),
        version: ver,
        sha256: digest,
        artifact_path: String::from("packages/pkg.sexpkg"),
        dependencies: Vec::new(),
    }]);
    let mut blobs = BTreeMap::new();
    blobs.insert(pkg_name, blob_payload);

    let bundle = AirGapBundle::export(lockfile, &blobs).expect("valid AirGapBundle must export");
    let wire = bundle.to_bytes();

    let decoded = AirGapBundle::from_bytes(&wire).expect("valid SEXAIR01 bundle must decode");
    assert_eq!(bundle, decoded);
    assert!(decoded.import_into_store().is_ok());

    // 1. Tamper without fixing SHA-256 trailer -> must fail.
    let mutations = c.next_bytes(24);
    let mut tampered = wire.clone();
    apply_mutations(&mut tampered, mutations);
    if tampered != wire {
        assert!(
            AirGapBundle::from_bytes(&tampered).is_err(),
            "tampered SEXAIR01 bundle must fail digest or header verification"
        );
    }

    // 2. Mutate body AND recompute trailing SHA-256 to reach deep lockfile/blob validation.
    if wire.len() > 40 {
        let mut deep = wire.clone();
        let body_len = deep.len() - 32;
        apply_mutations(&mut deep[8..body_len], mutations);
        let new_sha = pkg_sha256(&deep[..body_len]);
        deep[body_len..].copy_from_slice(&new_sha);
        let _ = AirGapBundle::from_bytes(&deep);
    }

    // 3. Truncation check.
    let trunc = usize::from(c.next_u16()) % wire.len();
    assert!(matches!(
        AirGapBundle::from_bytes(&wire[..trunc]),
        Err(AirGapError::Truncated | AirGapError::BundleDigestMismatch { .. })
    ));
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    // Always run cross-protocol raw confusion on the full payload.
    fuzz_cross_protocol_raw(data);

    let mode = data[0];
    let mut cursor = ByteCursor::new(&data[1..]);

    match mode % 5 {
        0 => fuzz_sxtp_wire(&mut cursor),
        1 => fuzz_sxth_wire(&mut cursor),
        2 => fuzz_sxcd_wire(&mut cursor),
        3 => fuzz_sexair01_wire(&mut cursor),
        _ => {
            fuzz_sxtp_wire(&mut cursor);
            fuzz_sxth_wire(&mut cursor);
            fuzz_sxcd_wire(&mut cursor);
            fuzz_sexair01_wire(&mut cursor);
        }
    }
});
