// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

extern crate alloc;

use alloc::collections::BTreeMap;
use libfuzzer_sys::fuzz_target;

#[allow(dead_code)]
#[path = "../../apps/kaleidoscope/src/unified_conquest_engine.rs"]
mod unified_conquest_engine;

#[allow(dead_code)]
#[path = "../../apps/kaleidoscope/src/x9_tab_teleport.rs"]
mod x9_tab_teleport;

use unified_conquest_engine::{
    CacheControlDirectives, Canvas2dCommand, ContentEncoding, CspPolicy, DamageRect, DrmScheme,
    EngineError, GpuApi, GpuDrawBatch, KaleidoscopeEngine, Macrotask, MediaCodec,
    MediaStreamRequest, NavigationRequest, Origin, ParsedUrl, SiteInstanceAllocator,
    Stage7Present, TransportCapabilities, WasmModuleRequest, PKU_KEY_MAX, PKU_KEY_MIN,
};
use x9_tab_teleport::{
    decode_teleport_packet, encode_teleport_packet, FallbackReason, FormDraftEntry, FormFieldKind,
    RemoteGpuOffloadSession, RemoteGpuStreamConfig, SameSitePolicy, TabStateSnapshot,
    TabTeleportCoordinator, TeleportCookie, TeleportError, TeleportExportOptions, TeleportPacket,
    TrustedPeerNode, WebGpuOffloadMode, REMOTE_GPU_HEARTBEAT_TIMEOUT_MS,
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
        let lo = u64::from(self.next_u32());
        let hi = u64::from(self.next_u32());
        lo | (hi << 32)
    }

    fn next_f32_raw(&mut self) -> f32 {
        f32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_f32_finite(&mut self, min: f32, max: f32) -> f32 {
        let u = f32::from(self.next_u16()) / f32::from(u16::MAX);
        min + u * (max - min)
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

fn fuzz_conquest_engine(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let raw_str = String::from_utf8_lossy(&raw[..raw.len().min(2048)]);

    // 1. Direct parser fuzzing on raw bytes.
    let _ = ParsedUrl::parse(&raw_str);
    let _ = CacheControlDirectives::parse(&raw_str);
    let _ = CspPolicy::parse(&raw_str);

    // 2. Full 8-stage KaleidoscopeEngine navigation with fuzzed inputs.
    let mut engine = KaleidoscopeEngine::new();
    let tab1 = engine.open_tab();
    let tab2 = engine.open_tab();

    let url_choice = match c.next_u8() % 4 {
        0 => format!("https://app.example.org/{}", c.next_string(32)),
        1 => format!("http://www.youtube.com/watch?v={}", c.next_string(16)),
        2 => format!("https://www.figma.com/file/{}", c.next_string(16)),
        _ => c.next_string(96),
    };

    let mut req = NavigationRequest::simple(&url_choice, &raw_str);
    req.now_secs = 1_700_000_000u64.saturating_add(u64::from(c.next_u16()));
    req.transport_caps = TransportCapabilities {
        supports_tls13: c.next_bool(),
        supports_h3: c.next_bool(),
        supports_h2: c.next_bool(),
        zero_rtt_enabled: c.next_bool(),
    };
    req.content_encoding = match c.next_u8() % 4 {
        0 => ContentEncoding::Identity,
        1 => ContentEncoding::Gzip,
        2 => ContentEncoding::Brotli,
        _ => ContentEncoding::Zstd,
    };
    req.encoded_bytes = usize::from(c.next_u16()).max(1);
    if c.next_bool() {
        req.decoded_bytes_override = Some(usize::from(c.next_u16()));
    }
    req.viewport_width = c.next_f32_finite(320.0, 3840.0);
    req.viewport_height = c.next_f32_finite(240.0, 2160.0);
    req.scroll_y = c.next_f32_finite(-50.0, 4000.0);

    let mut headers = BTreeMap::new();
    headers.insert(String::from("Cache-Control"), c.next_string(64));
    headers.insert(String::from("Content-Security-Policy"), c.next_string(64));
    if c.next_bool() {
        headers.insert(
            String::from("Cross-Origin-Opener-Policy"),
            String::from("same-origin"),
        );
        headers.insert(
            String::from("Cross-Origin-Embedder-Policy"),
            String::from("require-corp"),
        );
    }
    if c.next_bool() {
        headers.insert(
            String::from("Strict-Transport-Security"),
            String::from("max-age=31536000; includeSubDomains"),
        );
    }
    req.response_headers = headers;

    req.hot_loop_hints = vec![(String::from("renderLoop"), u32::from(c.next_u16()))];
    req.wasm_requests = vec![WasmModuleRequest {
        name: String::from("canvas.wasm"),
        byte_len: usize::from(c.next_u16()),
        requires_shared_memory: c.next_bool(),
        uses_simd: c.next_bool(),
        uses_threads: c.next_bool(),
    }];
    req.macrotasks = vec![Macrotask {
        label: String::from("hydrate"),
        enqueued_microtasks: vec![String::from("promise.then"), String::from("queueMicrotask")],
    }];
    req.gpu_batches = vec![GpuDrawBatch {
        api: if c.next_bool() {
            GpuApi::WebGpu
        } else {
            GpuApi::WebGl2
        },
        pipeline_label: String::from("pbr_pass"),
        vertex_count: u32::from(c.next_u16()),
        instance_count: u32::from(c.next_u8()),
        compute_dispatches: u32::from(c.next_u8() % 4),
    }];
    req.canvas_commands = vec![
        Canvas2dCommand::ClearRect { w: 1280, h: 720 },
        Canvas2dCommand::DrawSvgNode {
            node_count: u32::from(c.next_u8()),
        },
    ];
    if c.next_bool() {
        req.media_stream = Some(MediaStreamRequest {
            stream_url: String::from("https://cdn.example.org/4k.mpd"),
            max_width: 3840,
            max_height: 2160,
            max_fps: 60,
            codec: match c.next_u8() % 3 {
                0 => MediaCodec::Av1,
                1 => MediaCodec::Vp9,
                _ => MediaCodec::H264,
            },
            bandwidth_kbps: u32::from(c.next_u16()).saturating_add(1_000),
            drm_scheme: if c.next_bool() {
                DrmScheme::ClearKey
            } else {
                DrmScheme::None
            },
            clear_key_valid: c.next_bool(),
            cinema_offload_requested: c.next_bool(),
        });
    }
    req.damage_rects = vec![
        DamageRect {
            x: u32::from(c.next_u8()),
            y: u32::from(c.next_u8()),
            width: u32::from(c.next_u8()).saturating_add(1),
            height: u32::from(c.next_u8()).saturating_add(1),
        },
        DamageRect {
            x: u32::from(c.next_u8()),
            y: u32::from(c.next_u8()),
            width: u32::from(c.next_u8()),
            height: u32::from(c.next_u8()),
        },
    ];

    if let Ok(out) = engine.navigate(tab1, &req) {
        assert!(
            (PKU_KEY_MIN..=PKU_KEY_MAX).contains(&out.stage2.pku_key),
            "allocated PKU key must stay within hardware range 1..=15"
        );
        let _ = engine.navigate_spa(tab1, "/next-view?tab=1", "Next", &req.damage_rects);
        let _ = engine.go_back_bfcache(tab1);
    }

    // Exercise damage-rect coalescing directly.
    let _ = Stage7Present::coalesce_damage_rects(&req.damage_rects);

    // 3. Security Invariant: Cross-origin OOPIF & SiteInstance PKU distinct keys.
    let mut parent_req = NavigationRequest::simple(
        "https://parent.kaleidoscope.example/dashboard",
        "<html><head><title>Parent</title></head><body><main>Root</main></body></html>",
    );
    parent_req.response_headers.insert(
        String::from("Cache-Control"),
        String::from("max-age=60"),
    );
    let parent_out = engine
        .navigate(tab2, &parent_req)
        .expect("valid parent navigation must succeed");
    assert!((PKU_KEY_MIN..=PKU_KEY_MAX).contains(&parent_out.stage2.pku_key));

    let child_tab = engine.open_tab();
    let mut child_req = NavigationRequest::simple(
        "https://iframe.thirdparty.example/embed",
        "<html><body><p>Isolated frame</p></body></html>",
    );
    child_req.parent_frame = Some((parent_out.stage2.origin.clone(), parent_out.stage2.pku_key));
    let child_out = engine
        .navigate(child_tab, &child_req)
        .expect("cross-origin child navigation must succeed");
    assert!(
        (PKU_KEY_MIN..=PKU_KEY_MAX).contains(&child_out.stage2.pku_key),
        "child PKU key must be within 1..=15"
    );
    assert_ne!(
        child_out.stage2.pku_key, parent_out.stage2.pku_key,
        "cross-origin OOPIF must receive a distinct hardware PKU key from its parent"
    );

    // Direct SiteInstanceAllocator distinct PKU key check.
    let mut alloc = SiteInstanceAllocator::new();
    let origin_a = Origin {
        scheme: String::from("https"),
        host: String::from("alpha.example"),
        port: 443,
    };
    let origin_b = Origin {
        scheme: String::from("https"),
        host: String::from("beta.example"),
        port: 443,
    };
    let (_, pku_a) = alloc.allocate(&origin_a, false, None);
    let (_, pku_b) = alloc.allocate(&origin_b, false, Some(pku_a));
    assert_ne!(pku_a, pku_b, "distinct origins must not share a PKU key");

    // 4. Security Invariant: Cross-origin SPA pushState must be refused.
    assert!(
        matches!(
            engine.navigate_spa(tab2, "https://attacker.example/spoof", "Spoof", &[]),
            Err(EngineError::CrossOriginPushState { .. })
        ),
        "cross-origin SPA pushState must be rejected"
    );

    // 5. Security Invariant: HSTS downgrade without TLS 1.3 must be blocked.
    let mut hsts_downgrade = NavigationRequest::simple(
        "http://www.youtube.com/watch?v=1",
        "<html><body>blocked</body></html>",
    );
    hsts_downgrade.transport_caps.supports_tls13 = false;
    assert!(
        matches!(
            engine.navigate(tab2, &hsts_downgrade),
            Err(EngineError::HstsDowngradeBlocked(_))
        ),
        "HSTS host without TLS 1.3 must fail closed"
    );

    // 6. Security Invariant: Compression expansion bomb must be rejected.
    let mut bomb = NavigationRequest::simple(
        "https://bomb.example/payload",
        "<html><body>bomb</body></html>",
    );
    bomb.content_encoding = ContentEncoding::Brotli;
    bomb.encoded_bytes = 32;
    bomb.decoded_bytes_override = Some(32 * 500);
    assert!(
        matches!(
            engine.navigate(tab2, &bomb),
            Err(EngineError::DecodeExpansionRatioExceeded { .. })
        ),
        "decompression expansion ratio > 100x must be rejected"
    );
}

fn make_peer(
    id_tag: u64,
    collar_trusted: bool,
    consent_granted: bool,
    mutually_attested: bool,
    attestation_fingerprint: [u8; 32],
    gpu_offload_capable: bool,
) -> TrustedPeerNode {
    TrustedPeerNode {
        peer_id: TrustedPeerNode::peer_id_from_u64(id_tag),
        display_name: format!("peer-{id_tag}"),
        sxp9_endpoint: format!("sxp9://peer-{id_tag}.local:9443"),
        collar_trusted,
        mutually_attested,
        attestation_fingerprint,
        consent_granted,
        gpu_offload_capable,
        max_remote_refresh_hz: 240,
        max_bandwidth_kbps: 50_000,
    }
}

fn fuzz_x9_tab_teleport(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. Direct wire parser fuzzing on raw bytes (zero panics).
    let _ = decode_teleport_packet(raw);

    // 2. Round-trip encode/decode + SHA-256 tamper refusal invariant.
    let history_len = usize::from(c.next_u8() % 4);
    let mut history_stack = Vec::with_capacity(history_len);
    for i in 0..history_len {
        history_stack.push(format!("https://app.example/step/{i}/{}", c.next_string(16)));
    }
    let history_index = if history_stack.is_empty() {
        0
    } else {
        (u32::from(c.next_u8())) % (history_stack.len() as u32)
    };

    let mut form_drafts = Vec::new();
    let draft_count = usize::from(c.next_u8() % 4);
    for i in 0..draft_count {
        let kind = match c.next_u8() % 5 {
            0 => FormFieldKind::Text,
            1 => FormFieldKind::TextArea,
            2 => FormFieldKind::Select,
            3 => FormFieldKind::Checkbox,
            _ => FormFieldKind::Password,
        };
        form_drafts.push(FormDraftEntry {
            field_name: format!("field_{i}"),
            kind,
            value: c.next_string(24),
        });
    }
    // Always include one Password draft and one HttpOnly cookie to test sensitive-session stripping.
    form_drafts.push(FormDraftEntry {
        field_name: String::from("user_password"),
        kind: FormFieldKind::Password,
        value: String::from("s3cr3t-passw0rd"),
    });

    let cookies = vec![
        TeleportCookie {
            name: String::from("theme"),
            value: c.next_string(16),
            domain: String::from("app.example"),
            path: String::from("/"),
            http_only: false,
            secure: true,
            same_site: SameSitePolicy::Lax,
        },
        TeleportCookie {
            name: String::from("sid_httponly"),
            value: String::from("top-secret-session-cookie"),
            domain: String::from("app.example"),
            path: String::from("/"),
            http_only: true,
            secure: true,
            same_site: SameSitePolicy::Strict,
        },
    ];

    let tab_id = c.next_u64().max(1);
    let seq_no = (c.next_u64() % 10_000).saturating_add(1);
    let packet = TeleportPacket {
        tab_id,
        origin: String::from("https://app.example"),
        current_url: format!("https://app.example/{}", c.next_string(24)),
        history_stack: history_stack.clone(),
        history_index,
        scroll_x: c.next_f32_raw(),
        scroll_y: c.next_f32_raw(),
        form_draft_snapshot: form_drafts.clone(),
        cookies: cookies.clone(),
        media_pts_us: if c.next_bool() {
            Some(c.next_u64())
        } else {
            None
        },
        media_playing: c.next_bool(),
        webgpu_offload_mode: if c.next_bool() {
            WebGpuOffloadMode::RemoteGpuStream240Hz
        } else {
            WebGpuOffloadMode::Local
        },
        offload_config: RemoteGpuStreamConfig {
            target_refresh_hz: match c.next_u8() % 3 {
                0 => 60,
                1 => 120,
                _ => 240,
            },
            width: 1920,
            height: 1080,
            bandwidth_cap_kbps: 25_000,
        },
        sequence_no: seq_no,
        encrypted_session_present: false,
        encrypted_session_blob: Vec::new(),
        sha256_digest: [0u8; 32],
    };

    if let Ok(wire) = encode_teleport_packet(&packet) {
        let decoded = decode_teleport_packet(&wire)
            .expect("freshly encoded SXTP packet must decode cleanly");
        assert_eq!(decoded.tab_id, packet.tab_id);
        assert_eq!(decoded.sequence_no, packet.sequence_no);
        assert!(decoded.scroll_x.is_finite() && decoded.scroll_x >= 0.0);
        assert!(decoded.scroll_y.is_finite() && decoded.scroll_y >= 0.0);

        // Security Invariant: Flipping any bit past the 5-byte magic+version header MUST fail SHA-256 verification.
        let mut tampered = wire.clone();
        let body_span = tampered.len().saturating_sub(5).max(1);
        let flip_idx = 5 + (usize::from(c.next_u16()) % body_span);
        let flip_mask = 1u8 << (c.next_u8() % 8);
        tampered[flip_idx] ^= flip_mask;
        assert!(
            matches!(
                decode_teleport_packet(&tampered),
                Err(TeleportError::IntegrityDigestMismatch)
            ),
            "tampered SXTP packet at byte {flip_idx} must be rejected with IntegrityDigestMismatch"
        );
    }

    // 3. Collar-gated Coordinator: export, import, replay refusal, sensitive-session stripping, & GPU fallback.
    let key_a = [0xA5u8; 32];
    let key_b = [0x5Au8; 32];
    let id_a = TrustedPeerNode::peer_id_from_u64(1);
    let id_b = TrustedPeerNode::peer_id_from_u64(2);
    let id_unattested = TrustedPeerNode::peer_id_from_u64(3);
    let id_untrusted = TrustedPeerNode::peer_id_from_u64(4);
    let id_no_consent = TrustedPeerNode::peer_id_from_u64(5);

    let mut sender = TabTeleportCoordinator::new(id_a, key_a);
    let mut receiver = TabTeleportCoordinator::new(id_b, key_b);

    sender.graft_peer(make_peer(2, true, true, true, key_b, true));
    sender.graft_peer(make_peer(3, true, true, false, [0x11; 32], false));
    sender.graft_peer(make_peer(4, false, true, false, [0x22; 32], false));
    sender.graft_peer(make_peer(5, true, false, false, [0x33; 32], false));
    receiver.graft_peer(make_peer(1, true, true, true, key_a, true));

    let snapshot = TabStateSnapshot {
        tab_id,
        origin: String::from("https://app.example"),
        current_url: String::from("https://app.example/workspace"),
        history_stack,
        history_index,
        scroll_x: c.next_f32_finite(0.0, 1000.0),
        scroll_y: c.next_f32_finite(0.0, 5000.0),
        form_draft_snapshot: form_drafts,
        cookies,
        media_pts_us: Some(42_000_000),
        media_playing: true,
        webgpu_offload_mode: WebGpuOffloadMode::Local,
    };

    // Unattested peer requesting encrypted session must fail closed.
    let sens_opts = TeleportExportOptions {
        include_encrypted_session: true,
        webgpu_offload_mode: WebGpuOffloadMode::Local,
        offload_config: RemoteGpuStreamConfig::default_local(),
    };
    assert_eq!(
        sender.export_tab_packet(&id_unattested, &snapshot, sens_opts),
        Err(TeleportError::UnattestedPeerForSensitiveSession)
    );
    assert_eq!(
        sender.export_tab_packet(&id_untrusted, &snapshot, TeleportExportOptions::default()),
        Err(TeleportError::UntrustedPeer)
    );
    assert_eq!(
        sender.export_tab_packet(&id_no_consent, &snapshot, TeleportExportOptions::default()),
        Err(TeleportError::CollarConsentRequired)
    );

    // Plaintext export to unattested peer must strip Password drafts & HttpOnly cookies.
    let stripped_wire = sender
        .export_tab_packet(&id_unattested, &snapshot, TeleportExportOptions::default())
        .expect("plaintext export to trusted+consented peer must succeed");
    let stripped_pkt = decode_teleport_packet(&stripped_wire).expect("stripped packet must decode");
    assert!(
        !stripped_pkt
            .form_draft_snapshot
            .iter()
            .any(|d| d.kind == FormFieldKind::Password),
        "Password form drafts must never leak in plaintext SXTP export"
    );
    assert!(
        !stripped_pkt.cookies.iter().any(|ck| ck.http_only),
        "HttpOnly cookies must never leak in plaintext SXTP export"
    );

    // Mutually attested export + import + sequence replay refusal.
    let use_remote_gpu = c.next_bool();
    let export_opts = TeleportExportOptions {
        include_encrypted_session: c.next_bool(),
        webgpu_offload_mode: if use_remote_gpu {
            WebGpuOffloadMode::RemoteGpuStream240Hz
        } else {
            WebGpuOffloadMode::Local
        },
        offload_config: RemoteGpuStreamConfig {
            target_refresh_hz: 240,
            width: 2560,
            height: 1440,
            bandwidth_cap_kbps: 40_000,
        },
    };
    let wire = sender
        .export_tab_packet(&id_b, &snapshot, export_opts)
        .expect("attested peer export must succeed");
    let now_ms = 10_000u64;
    let restored = receiver
        .import_tab_packet(&id_a, &wire, now_ms)
        .expect("first import of attested SXTP packet must succeed");
    let accepted_seq = restored.sequence_no;

    // Security Invariant: Replaying the exact same wire packet MUST be refused with ReplayDetected.
    assert_eq!(
        receiver.import_tab_packet(&id_a, &wire, now_ms + 10),
        Err(TeleportError::ReplayDetected {
            received: accepted_seq,
            last_accepted: accepted_seq,
        }),
        "replaying a previously accepted SXTP sequence_no must be rejected"
    );

    // Exercise RemoteGpuOffloadSession lifecycle + heartbeat timeout fallback to Local.
    if use_remote_gpu {
        if let Some(sess) = receiver.offload_session_mut(tab_id) {
            sess.record_remote_frame(now_ms + 4, u64::from(c.next_u16()));
            sess.record_dropped_frame();
            sess.record_heartbeat(now_ms + 16);
        }
        let mode_after_timeout = receiver
            .tick_offload_health(tab_id, now_ms + 16 + REMOTE_GPU_HEARTBEAT_TIMEOUT_MS + 1)
            .expect("offload session must exist");
        assert_eq!(
            mode_after_timeout,
            WebGpuOffloadMode::Local,
            "remote WebGPU offload must gracefully fall back to Local after heartbeat timeout"
        );
    } else if let Some(peer) = receiver.peer(&id_a).cloned() {
        if let Ok(mut sess) = RemoteGpuOffloadSession::negotiate(
            tab_id,
            &peer,
            RemoteGpuStreamConfig {
                target_refresh_hz: 120,
                width: 1920,
                height: 1080,
                bandwidth_cap_kbps: 20_000,
            },
            now_ms,
        ) {
            sess.record_remote_frame(now_ms + 8, 2500);
            sess.hotswap_to_local(FallbackReason::ManualHotswapToLocal);
            assert_eq!(sess.mode, WebGpuOffloadMode::Local);
        }
    }
    let _ = receiver.prune_peer(&id_a);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 3 {
        0 => fuzz_conquest_engine(&mut cursor, payload),
        1 => fuzz_x9_tab_teleport(&mut cursor, payload),
        _ => {
            fuzz_conquest_engine(&mut cursor, payload);
            fuzz_x9_tab_teleport(&mut cursor, payload);
        }
    }
});
