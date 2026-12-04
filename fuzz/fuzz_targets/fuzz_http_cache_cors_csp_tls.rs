// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_http::http_cache_compress::{
    decode_brotli, decode_content, decode_content_chain, decode_deflate_auto, decode_gzip,
    decode_zstd, format_content_range, parse_content_encoding_header, parse_content_range,
    parse_range_header, resolve_byte_ranges, wrap_gzip_from_deflate, wrap_zlib_from_deflate,
    ByteRange, CacheControl, CachedResponse, ContentEncoding, ContentRange, DecodeError,
    DecoderLimits, HttpCache, RangeAssembler, RangeError,
};
use sex_http::tls13_trust_hsts::{
    match_san_dns, parse_hsts_header, verify_cert_chain, verify_ocsp_and_ct, AlpnProtocol,
    CertInfo, CipherSuite, EncryptedExtensionsMsg, FinishedMsg, HstsStore, OcspCertStatus,
    OcspResponse, RootCaStore, SctRecord, ServerHandshakeMessage, ServerHelloMsg, Tls13Client,
    TlsError, SHA256_LEN, TLS11_DOWNGRADE_SENTINEL, TLS12_DOWNGRADE_SENTINEL, TLS_VERSION_1_3,
};
use sex_http::web_security_policy::{
    check_corp, compute_referrer, CoepPolicy, CoopPolicy, CorpPolicy, CorsCredentialsMode,
    CorsDecision, CorsPolicy, CorsPreflightCache, CorsRejectionReason, CorsRequest,
    CspCheckContext, CspDirective, CspPolicy, CspSource, DocumentSecurityPolicy, Origin,
    ParsedUrl, PartitionedCookieJar, ReferrerPolicy,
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
        let mut buf = [0u8; 8];
        for b in &mut buf {
            *b = self.next_u8();
        }
        u64::from_le_bytes(buf)
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let want = self.next_u8() as usize;
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (want).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn fuzz_http_cache_compress(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(1024)]);

    // 1. Content-Encoding header parsing & bounded decompression.
    let limits = DecoderLimits {
        max_output_bytes: 4096,
        max_expansion_ratio: 16,
    };
    let enc_hdr = c.next_string(96);
    if let Ok(chain) = parse_content_encoding_header(&enc_hdr) {
        let capped_chain: Vec<ContentEncoding> = chain.into_iter().take(4).collect();
        if let Ok(out) = decode_content_chain(&capped_chain, raw, &limits) {
            assert!(out.len() <= limits.max_output_bytes);
        }
    }
    let _ = ContentEncoding::parse(&c.next_string(24));

    let payload = &raw[..raw.len().min(1024)];
    for enc in [
        ContentEncoding::Identity,
        ContentEncoding::Gzip,
        ContentEncoding::Deflate,
        ContentEncoding::Brotli,
        ContentEncoding::Zstd,
    ] {
        if let Ok(out) = decode_content(enc, payload, &limits) {
            assert!(
                out.len() <= limits.effective_max_output(payload.len()),
                "decode_content({:?}) exceeded effective_max_output",
                enc
            );
        }
    }
    let _ = decode_deflate_auto(payload, &limits);
    let _ = decode_gzip(payload, &limits);
    let _ = decode_brotli(payload, &limits);
    let _ = decode_zstd(payload, &limits);

    // 2. Adversarial GZIP / DEFLATE bomb refusal invariant.
    let bomb_plain = vec![b'A'; 4096];
    let bomb_deflate = miniz_oxide::deflate::compress_to_vec(&bomb_plain, 6);
    let bomb_gzip = wrap_gzip_from_deflate(&bomb_deflate, &bomb_plain);
    let bomb_zlib = wrap_zlib_from_deflate(&bomb_deflate, &bomb_plain);
    let strict_limits = DecoderLimits {
        max_output_bytes: 512,
        max_expansion_ratio: 10,
    };
    assert_eq!(
        decode_gzip(&bomb_gzip, &strict_limits),
        Err(DecodeError::BombDetected),
        "GZIP decompression bomb must be rejected with BombDetected"
    );
    assert_eq!(
        decode_deflate_auto(&bomb_zlib, &strict_limits),
        Err(DecodeError::BombDetected),
        "DEFLATE/zlib decompression bomb must be rejected with BombDetected"
    );
    assert_eq!(
        decode_deflate_auto(&bomb_deflate, &strict_limits),
        Err(DecodeError::BombDetected),
        "raw DEFLATE decompression bomb must be rejected with BombDetected"
    );

    // 3. HTTP 206 Range / Content-Range bounds & RangeAssembler safety.
    let total_len = u64::from(c.next_u16());
    let range_hdr = c.next_string(96);
    for candidate in [range_hdr.as_str(), text.as_ref()] {
        if let Ok(specs) = parse_range_header(candidate) {
            if let Ok(resolved) = resolve_byte_ranges(&specs, total_len) {
                for r in &resolved {
                    assert!(
                        r.start <= r.end && r.end < total_len,
                        "resolved range {:?} out of bounds for total_len={}",
                        r,
                        total_len
                    );
                    assert_eq!(r.len(), r.end - r.start + 1);
                }
            }
        }
    }

    let cr_hdr = c.next_string(96);
    if let Ok(cr) = parse_content_range(&cr_hdr) {
        let formatted = format_content_range(&cr);
        let _ = parse_content_range(&formatted);
    }

    let max_asm_bytes: usize = 2048;
    let total_opt = if c.next_bool() {
        Some(u64::from(c.next_u16() % 1024) + 1)
    } else {
        None
    };
    let mut assembler = RangeAssembler::new(total_opt, max_asm_bytes);
    let chunks = usize::from(c.next_u8() % 6);
    for _ in 0..chunks {
        let start = u64::from(c.next_u16() % 1500);
        let chunk = c.next_bytes(128);
        if !chunk.is_empty() {
            if let Ok(range) = ByteRange::new(start, start + chunk.len() as u64 - 1) {
                let cr = ContentRange::Satisfied {
                    range,
                    complete_length: total_opt,
                };
                let _ = assembler.insert_chunk(&cr, chunk);
            }
        }
        let _ = assembler.insert_range(start, chunk);
        assert!(
            assembler.received_bytes() as usize <= max_asm_bytes,
            "RangeAssembler exceeded max_total_bytes"
        );
    }
    // Adversarial oversized chunk must be refused with MemoryLimitExceeded.
    let mut small_asm = RangeAssembler::new(Some(64), 32);
    assert_eq!(
        small_asm.insert_range(0, &[0u8; 48]),
        Err(RangeError::MemoryLimitExceeded),
        "RangeAssembler must refuse chunk exceeding max_total_bytes"
    );
    let _ = assembler.is_complete();
    let _ = assembler.missing_ranges();
    let _ = assembler.assemble();
    let _ = assembler.read_at(0, 16);

    // 4. HTTP Cache-Control & HttpCache invariants.
    let _ = CacheControl::parse(&c.next_string(96));
    let mut cache = HttpCache::new(4096);
    let url = format!("https://cache.example.test/{}", c.next_string(32));
    let cc_val = c.next_string(64);
    let vary_val = c.next_string(48);
    let req_hdrs = vec![(String::from("Accept-Encoding"), String::from("gzip"))];
    let resp_hdrs = vec![
        (String::from("Cache-Control"), cc_val),
        (String::from("Vary"), vary_val),
        (String::from("ETag"), String::from("\"v1\"")),
    ];
    let resp = CachedResponse::from_response(200, resp_hdrs, c.next_bytes(128).to_vec(), 100);
    let _ = cache.store(&url, &req_hdrs, resp, 100);
    assert!(cache.current_bytes() <= 4096);
    let lookup = cache.lookup(&url, &req_hdrs, 100 + u64::from(c.next_u16()));
    let _ = lookup.conditional_request_headers();

    // Adversarial `no-store` and `Vary: *` must never be cached.
    let no_store_resp = CachedResponse::from_response(
        200,
        vec![(String::from("Cache-Control"), String::from("no-store, max-age=3600"))],
        b"secret".to_vec(),
        100,
    );
    assert!(
        !cache.store("https://cache.example.test/no-store", &req_hdrs, no_store_resp, 100),
        "HttpCache must refuse Cache-Control: no-store"
    );
    let vary_star_resp = CachedResponse::from_response(
        200,
        vec![
            (String::from("Cache-Control"), String::from("max-age=3600")),
            (String::from("Vary"), String::from("*")),
        ],
        b"vary-star".to_vec(),
        100,
    );
    assert!(
        !cache.store("https://cache.example.test/vary-star", &req_hdrs, vary_star_resp, 100),
        "HttpCache must refuse Vary: *"
    );
}

fn fuzz_web_security_policy(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(1024)]);

    // 1. URL / Origin / registrable domain parsing.
    let url_str = c.next_string(96);
    let _ = ParsedUrl::parse(&url_str);
    let _ = Origin::parse(&c.next_string(64));
    let _ = sex_http::web_security_policy::registrable_domain(&c.next_string(64));

    // 2. CORS evaluation + wildcard-with-credentials refusal invariant.
    let allow_origin = c.next_string(64);
    let allow_creds = if c.next_bool() { "true" } else { "false" };
    let allow_methods = c.next_string(48);
    let allow_headers = c.next_string(48);
    let max_age = c.next_string(16);
    let cors_policy = CorsPolicy::from_headers(&[
        ("Access-Control-Allow-Origin", allow_origin.as_str()),
        ("Access-Control-Allow-Credentials", allow_creds),
        ("Access-Control-Allow-Methods", allow_methods.as_str()),
        ("Access-Control-Allow-Headers", allow_headers.as_str()),
        ("Access-Control-Max-Age", max_age.as_str()),
    ]);
    let origin = Origin::tuple("https", "app.example.com", None);
    let target = ParsedUrl::parse("https://api.example.org/v1/items").unwrap();
    let creds_mode = match c.next_u8() % 3 {
        0 => CorsCredentialsMode::Omit,
        1 => CorsCredentialsMode::SameOrigin,
        _ => CorsCredentialsMode::Include,
    };
    let req = CorsRequest {
        origin: origin.clone(),
        target_url: target.clone(),
        method: c.next_string(12),
        headers: vec![(c.next_string(24), c.next_string(32))],
        credentials: creds_mode,
    };
    let _ = req.requires_preflight();
    let _ = req.build_preflight_headers();
    let _ = cors_policy.evaluate_actual(&req);
    let _ = cors_policy.evaluate_preflight(&req);
    let mut preflight_cache = CorsPreflightCache::new();
    preflight_cache.insert(&req, &cors_policy, 1000);
    let _ = preflight_cache.is_authorized(&req, 1000 + u64::from(c.next_u16()));
    preflight_cache.purge_expired(10_000);

    // Fetch spec invariant: ACAO: * with credentials == Include MUST be rejected.
    let wildcard_policy = CorsPolicy::from_headers(&[
        ("Access-Control-Allow-Origin", "*"),
        ("Access-Control-Allow-Credentials", "true"),
        ("Access-Control-Allow-Methods", "GET, POST, PUT"),
        ("Access-Control-Allow-Headers", "X-Custom"),
    ]);
    let cred_req = CorsRequest {
        origin: origin.clone(),
        target_url: target.clone(),
        method: String::from("PUT"),
        headers: vec![(String::from("X-Custom"), String::from("1"))],
        credentials: CorsCredentialsMode::Include,
    };
    assert_eq!(
        wildcard_policy.evaluate_actual(&cred_req),
        CorsDecision::Rejected(CorsRejectionReason::WildcardOriginWithCredentials),
        "CORS wildcard origin with credentials:include must be rejected on actual request"
    );
    assert_eq!(
        wildcard_policy.evaluate_preflight(&cred_req),
        CorsDecision::Rejected(CorsRejectionReason::WildcardOriginWithCredentials),
        "CORS wildcard origin with credentials:include must be rejected on preflight"
    );

    // 3. CSP3 parsing, directive checks, and violation report JSON.
    let csp_str = c.next_string(192);
    for candidate in [csp_str.as_str(), text.as_ref()] {
        let policy = CspPolicy::parse(candidate);
        let ro_policy = CspPolicy::parse_report_only(candidate);
        let ctx = CspCheckContext {
            document_url: "https://app.example.com/index.html",
            resource_url: Some("https://cdn.example.net/app.js"),
            nonce: Some("nonce-fuzz-123"),
            hashes: &[],
            is_inline: c.next_bool(),
            is_parser_inserted: c.next_bool(),
        };
        if let Err(report) = policy.check(CspDirective::ScriptSrc, &ctx) {
            let _ = report.to_json();
        }
        let _ = ro_policy.check(CspDirective::DefaultSrc, &ctx);
        let _ = policy.check_frame_ancestors("https://app.example.com/", &["https://app.example.com"]);
        let _ = policy.maybe_upgrade_url(&target);
    }
    let _ = CspSource::parse(&c.next_string(64));

    // 4. COOP / COEP / CORP / Referrer-Policy / PartitionedCookieJar.
    let coop_hdr = c.next_string(48);
    let coep_hdr = c.next_string(48);
    let corp_hdr = c.next_string(48);
    let ref_hdr = c.next_string(48);
    let doc_url = ParsedUrl::parse("https://app.example.com/page").unwrap();
    let doc_policy = DocumentSecurityPolicy::from_response_headers(
        doc_url.clone(),
        &[
            ("Content-Security-Policy", csp_str.as_str()),
            ("Cross-Origin-Opener-Policy", coop_hdr.as_str()),
            ("Cross-Origin-Embedder-Policy", coep_hdr.as_str()),
            ("Referrer-Policy", ref_hdr.as_str()),
        ],
    );
    let _ = doc_policy.is_cross_origin_isolated();
    let _ = doc_policy.can_unlock_shared_array_buffer();
    let _ = doc_policy.compute_referrer(&target);
    let _ = CoopPolicy::parse(&coop_hdr);
    let coep = CoepPolicy::parse(&coep_hdr);
    let corp = CorpPolicy::parse(&corp_hdr);
    let _ = check_corp(&origin, &target.origin(), corp, coep, c.next_bool());
    if let Some(rp) = ReferrerPolicy::parse(&ref_hdr) {
        let _ = compute_referrer(rp, &doc_url, &target);
    }

    let mut jar = PartitionedCookieJar::new();
    let set_cookie = c.next_string(128);
    let _ = jar.set_cookie_header(&set_cookie, &origin, &doc_url, 1000);
    let _ = jar.cookie_header_for_request(&origin, &doc_url, false, c.next_bool(), 1000);
    jar.purge_expired(10_000);
}

fn fuzz_tls13_trust_hsts(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. TLS 1.3 handshake state machine & downgrade sentinel invariant.
    let mut client_random = [0u8; 32];
    for (i, b) in client_random.iter_mut().enumerate() {
        *b = raw.get(i).copied().unwrap_or(i as u8);
    }
    let mut client = Tls13Client::new(
        "api.example.com",
        vec![
            CipherSuite::TlsAes128GcmSha256,
            CipherSuite::TlsChacha20Poly1305Sha256,
        ],
        vec![AlpnProtocol::H2, AlpnProtocol::Http11],
        client_random,
    );
    if c.next_bool() {
        let _ = client.enable_early_data([0x5Au8; SHA256_LEN], 4096);
    }
    let _ = client.start_handshake(&[0x11u8; 32]);
    let _ = client.send_early_data(&c.next_string(8), c.next_bytes(64));

    let mut server_random = [0u8; 32];
    for b in &mut server_random {
        *b = c.next_u8();
    }
    let sh = ServerHelloMsg {
        negotiated_version: if c.next_bool() {
            TLS_VERSION_1_3
        } else {
            c.next_u16()
        },
        random: server_random,
        cipher_suite: if c.next_bool() {
            CipherSuite::TlsAes128GcmSha256
        } else {
            CipherSuite::TlsAes256GcmSha384
        },
        key_share: c.next_bytes(32).to_vec(),
    };
    let _ = client.process_server_message(ServerHandshakeMessage::ServerHello(sh));
    let _ = client.process_server_message(ServerHandshakeMessage::EncryptedExtensions(
        EncryptedExtensionsMsg {
            alpn: Some(AlpnProtocol::H2),
            early_data_accepted: c.next_bool(),
        },
    ));
    let _ = client.process_server_message(ServerHandshakeMessage::Finished(FinishedMsg {
        verify_data: [0u8; SHA256_LEN],
    }));

    // Adversarial RFC 8446 §4.1.3 downgrade sentinels MUST be rejected.
    for sentinel in [TLS12_DOWNGRADE_SENTINEL, TLS11_DOWNGRADE_SENTINEL] {
        let mut dg_client = Tls13Client::new(
            "secure.example.com",
            vec![CipherSuite::TlsAes128GcmSha256],
            vec![AlpnProtocol::H2],
            [0x22u8; 32],
        );
        let _ = dg_client.start_handshake(&[0x33u8; 32]);
        let mut bad_random = [0x44u8; 32];
        bad_random[24..32].copy_from_slice(&sentinel);
        let res = dg_client.process_server_message(ServerHandshakeMessage::ServerHello(
            ServerHelloMsg {
                negotiated_version: TLS_VERSION_1_3,
                random: bad_random,
                cipher_suite: CipherSuite::TlsAes128GcmSha256,
                key_share: vec![0x55u8; 32],
            },
        ));
        assert_eq!(
            res,
            Err(TlsError::DowngradeDetected),
            "TLS 1.3 client must reject downgrade sentinel {:?}",
            sentinel
        );
    }

    // 2. SAN wildcard matching & RFC 6125 invariants.
    let pat = c.next_string(64);
    let host = c.next_string(64);
    let _ = match_san_dns(&pat, &host);

    assert!(
        match_san_dns("*.example.com", "api.example.com"),
        "single-label SAN wildcard must match"
    );
    assert!(
        !match_san_dns("*.example.com", "a.b.example.com"),
        "SAN wildcard must not match multiple labels"
    );
    assert!(
        !match_san_dns("*.example.com", "example.com"),
        "SAN wildcard must not match bare apex domain"
    );
    assert!(
        !match_san_dns("*.*.example.com", "a.b.example.com"),
        "multiple wildcards in SAN pattern must be rejected"
    );
    assert!(
        !match_san_dns("a*.example.com", "ab.example.com"),
        "partial-label SAN wildcard must be rejected"
    );
    assert!(
        !match_san_dns("*.com", "example.com"),
        "TLD-level SAN wildcard must be rejected"
    );

    // 3. Certificate chain + OCSP + CT verification.
    let now = c.next_u64();
    let root_key = [0xAAu8; SHA256_LEN];
    let leaf_key = [0xBBu8; SHA256_LEN];
    let root = CertInfo {
        subject: String::from("CN=SexOS Test Root CA"),
        issuer: String::from("CN=SexOS Test Root CA"),
        san_dns_names: Vec::new(),
        not_before: 100,
        not_after: 10_000,
        is_ca: true,
        path_len_constraint: Some(1),
        key_id: root_key,
        authority_key_id: root_key,
        signature_valid: true,
    };
    let leaf = CertInfo {
        subject: c.next_string(48),
        issuer: root.subject.clone(),
        san_dns_names: vec![pat, String::from("*.example.com")],
        not_before: 100,
        not_after: 5_000,
        is_ca: c.next_bool(),
        path_len_constraint: None,
        key_id: leaf_key,
        authority_key_id: root_key,
        signature_valid: c.next_bool(),
    };
    let mut roots = RootCaStore::new();
    roots.add_root(root);
    let _ = verify_cert_chain(&[leaf.clone()], &host, now, &roots);

    let ocsp = OcspResponse {
        cert_key_id: leaf_key,
        issuer_key_id: root_key,
        status: match c.next_u8() % 3 {
            0 => OcspCertStatus::Good,
            1 => OcspCertStatus::Revoked {
                revoked_at: 200,
                reason: Some(1),
            },
            _ => OcspCertStatus::Unknown,
        },
        this_update: 100,
        next_update: 5_000,
        signature_valid: c.next_bool(),
    };
    let scts = vec![
        SctRecord {
            log_id: [1u8; SHA256_LEN],
            cert_key_id: leaf_key,
            timestamp: 150,
            version: 0,
            signature_valid: c.next_bool(),
        },
        SctRecord {
            log_id: [2u8; SHA256_LEN],
            cert_key_id: leaf_key,
            timestamp: 160,
            version: 0,
            signature_valid: c.next_bool(),
        },
    ];
    let _ = verify_ocsp_and_ct(&leaf, &ocsp, &scts, now);

    // 4. HSTS header parsing & URL upgrade.
    let hsts_hdr = c.next_string(96);
    let _ = parse_hsts_header(&hsts_hdr);
    let mut hsts = HstsStore::new();
    let _ = hsts.apply_header(&host, &hsts_hdr, true, now);
    let _ = hsts.is_hsts_host(&host, now);
    let _ = hsts.upgrade_url(&c.next_string(96), now);
    hsts.purge_expired(now.saturating_add(1_000_000));
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 4 {
        0 => fuzz_http_cache_compress(&mut cursor, payload),
        1 => fuzz_web_security_policy(&mut cursor, payload),
        2 => fuzz_tls13_trust_hsts(&mut cursor, payload),
        _ => {
            fuzz_http_cache_compress(&mut cursor, payload);
            fuzz_web_security_policy(&mut cursor, payload);
            fuzz_tls13_trust_hsts(&mut cursor, payload);
        }
    }
});
