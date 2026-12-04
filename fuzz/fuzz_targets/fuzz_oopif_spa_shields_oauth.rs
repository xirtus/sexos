// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_web::client_hints_shields::{
    AcceptChStore, ClientHint, FingerprintShield, FramePolicyContext, Origin as HintsOrigin,
    PermissionsPolicy, PolicyFeature, ShieldLevel, UserAgentHints,
};
use sex_web::oauth_auth_flow::{
    generate_pkce_s256, generate_pkce_s256_from_entropy, is_valid_https_url, is_valid_redirect_uri,
    validate_pkce_verifier, verify_pkce_s256, CredentialKind, CredentialMediation, CredentialVault,
    FedCmAccount, FedCmBroker, FedCmConsent, FedCmRequest, HttpsOrigin, IdentityProviderConfig,
    OAuthCallback, OAuthError, OAuthFlowManager, OAuthRequest,
};
use sex_web::oopif_isolation::{
    CspFrameAncestors, FrameNavigationPolicy, FrameTree, OriginTuple, PostMessageEnvelope,
    PostMessageError, SandboxFlags, TargetOrigin, Transferable, XFrameOptions,
};
use sex_web::spa_navigation::{
    BfCache, BfCacheSignals, BfCacheSnapshot, HistoryState, NavError, NavigateOptions,
    NavigationController, ParsedUrl, ScrollRestoration, SessionHistory,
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

fn fuzz_oopif_isolation(c: &mut ByteCursor<'_>) {
    // 1. OriginTuple, SandboxFlags, X-Frame-Options, CSP frame-ancestors parsing.
    let _ = OriginTuple::parse_url(&c.next_string(96));
    let sb = SandboxFlags::parse_attribute(&c.next_string(64));
    let xfo = XFrameOptions::parse_header(&c.next_string(48));
    let csp = CspFrameAncestors::parse_csp(&c.next_string(96));

    let root_origin = OriginTuple::new("https", "app.example.com", 443);
    let mut tree = FrameTree::new("https://app.example.com/", root_origin.clone()).unwrap();
    let root_id = tree.root_id();
    assert!(
        tree.isolation_manager().verify_isolation_invariant(),
        "initial FrameTree must satisfy PKU isolation invariant"
    );

    let child_origins = [
        OriginTuple::new("https", "app.example.com", 443),
        OriginTuple::new("https", "payments.example.org", 443),
        OriginTuple::new("https", "ads.example.net", 443),
        OriginTuple::new("https", "widgets.example.io", 443),
    ];

    let mut frames = vec![root_id];
    let ops = 1 + usize::from(c.next_u8() % 6);
    for i in 0..ops {
        let parent = frames[usize::from(c.next_u8()) % frames.len()];
        let target_origin = child_origins[usize::from(c.next_u8()) % child_origins.len()].clone();
        let sandbox = if c.next_bool() { Some(sb) } else { None };
        let policy = match c.next_u8() % 3 {
            0 => FrameNavigationPolicy::allow_all(),
            1 => xfo
                .clone()
                .map(FrameNavigationPolicy::with_x_frame_options)
                .unwrap_or_else(FrameNavigationPolicy::allow_all),
            _ => csp
                .clone()
                .map(FrameNavigationPolicy::with_csp)
                .unwrap_or_else(FrameNavigationPolicy::allow_all),
        };
        let url = format!("{}/frame-{}", target_origin.serialize(), i);
        if let Ok(fid) = tree.create_iframe(parent, &url, target_origin, sandbox, &policy) {
            frames.push(fid);
        }
        assert!(
            tree.isolation_manager().verify_isolation_invariant(),
            "PKU isolation invariant violated after create_iframe"
        );
    }

    // 2. Cross-origin iframe PKU isolation + postMessage origin-mismatch drop invariant.
    let isolated_origin = OriginTuple::new("https", "bank.example.org", 443);
    if let Ok(bank_frame) = tree.create_iframe(
        root_id,
        "https://bank.example.org/vault",
        isolated_origin.clone(),
        None,
        &FrameNavigationPolicy::allow_all(),
    ) {
        let root_site = tree.site_instance_for_frame(root_id).unwrap().id;
        let bank_site = tree.site_instance_for_frame(bank_frame).unwrap().id;
        assert!(
            !tree.isolation_manager().shares_pku_key(root_site, bank_site),
            "cross-origin frames must never share a PKU key"
        );
        assert!(
            tree.isolation_manager().verify_isolation_invariant(),
            "PKU isolation invariant violated after cross-origin create_iframe"
        );

        let wrong_origin = OriginTuple::new("https", "evil.example.net", 443);
        let inbox_before = tree.peek_inbox(bank_frame).map_or(0, |q| q.len());
        let bad_msg = PostMessageEnvelope {
            source_frame: root_id,
            target_frame: bank_frame,
            target_origin: TargetOrigin::Exact(wrong_origin),
            payload: c.next_bytes(64).to_vec(),
            transfers: vec![Transferable::MessagePort {
                port_id: 1,
                entangled_peer_id: Some(2),
            }],
        };
        let res = tree.post_message(bad_msg);
        assert!(
            matches!(res, Err(PostMessageError::OriginMismatch { .. })),
            "postMessage with mismatched target_origin must be dropped with OriginMismatch, got {:?}",
            res
        );
        let inbox_after = tree.peek_inbox(bank_frame).map_or(0, |q| q.len());
        assert_eq!(
            inbox_before, inbox_after,
            "dropped postMessage must not deliver into recipient inbox"
        );

        // Matching target_origin must deliver cleanly.
        let good_msg = PostMessageEnvelope {
            source_frame: root_id,
            target_frame: bank_frame,
            target_origin: TargetOrigin::Exact(isolated_origin),
            payload: b"hello".to_vec(),
            transfers: Vec::new(),
        };
        let _ = tree.post_message(good_msg);
        let _ = tree.drain_inbox(bank_frame);

        // Navigate and remove, asserting PKU invariant holds throughout.
        let _ = tree.navigate_frame(
            bank_frame,
            "https://other.example.org/next",
            OriginTuple::new("https", "other.example.org", 443),
            &FrameNavigationPolicy::allow_all(),
        );
        assert!(
            tree.isolation_manager().verify_isolation_invariant(),
            "PKU isolation invariant violated after navigate_frame"
        );
        let _ = tree.remove_frame(bank_frame);
        assert!(
            tree.isolation_manager().verify_isolation_invariant(),
            "PKU isolation invariant violated after remove_frame"
        );
    }
}

fn fuzz_spa_navigation(c: &mut ByteCursor<'_>) {
    // 1. URL parsing & resolution.
    let raw_url = c.next_string(96);
    if let Ok(parsed) = ParsedUrl::parse_absolute(&raw_url) {
        let _ = parsed.resolve(&c.next_string(64));
        let _ = parsed.serialize();
    }

    // 2. SessionHistory pushState / replaceState + cross-origin SecurityError invariant.
    let mut history = SessionHistory::new("https://app.example.com/home").unwrap();
    let rel_url = c.next_string(64);
    let _ = history.push_state(HistoryState::Text(c.next_string(32)), Some(&rel_url));
    let _ = history.replace_state(HistoryState::Int(i64::from(c.next_u16())), Some(&c.next_string(48)));
    let _ = history.push_document(&c.next_string(64), HistoryState::Null);
    history.set_scroll_restoration(if c.next_bool() {
        ScrollRestoration::Auto
    } else {
        ScrollRestoration::Manual
    });
    history.set_current_scroll(f64::from(c.next_u16()), f64::from(c.next_u16()));
    let _ = history.back();
    let _ = history.forward();
    let _ = history.go(if c.next_bool() { -1 } else { 1 });
    let _ = history.drain_events();

    // Adversarial cross-origin pushState & replaceState MUST return NavError::SecurityError.
    let mut sec_hist = SessionHistory::new("https://app.example.com/dashboard").unwrap();
    let push_res = sec_hist.push_state(
        HistoryState::Text(String::from("spoof")),
        Some("https://evil.example.net/login"),
    );
    assert!(
        matches!(push_res, Err(NavError::SecurityError { .. })),
        "cross-origin pushState must fail with SecurityError, got {:?}",
        push_res
    );
    let replace_res = sec_hist.replace_state(
        HistoryState::Null,
        Some("http://app.example.com/downgrade"),
    );
    assert!(
        matches!(replace_res, Err(NavError::SecurityError { .. })),
        "cross-origin replaceState must fail with SecurityError, got {:?}",
        replace_res
    );

    // 3. BFCache eligibility & eviction.
    let cc_hdr = c.next_string(64);
    let signals = BfCacheSignals::from_cache_control(&cc_hdr);
    let _ = BfCache::evaluate_eligibility(&signals);
    let mut bf = BfCache::with_limits(4, 4096);
    let snap = BfCacheSnapshot::new(
        1,
        100,
        "https://app.example.com/home",
        vec![0u8; 32],
        sex_web::spa_navigation::ScrollPosition::ZERO,
    )
    .with_estimated_bytes(usize::from(c.next_u16() % 2048));
    let _ = bf.store(snap, &signals);
    let _ = bf.evict_under_memory_pressure(1024);
    let _ = bf.restore(1);

    // 4. NavigationController SPA interception.
    let mut nav = NavigationController::new("https://app.example.com/").unwrap();
    let intercept = c.next_bool();
    let _ = nav.navigate(
        &c.next_string(64),
        NavigateOptions::default(),
        |ev| {
            if intercept && ev.can_intercept {
                let _ = ev.intercept();
            }
        },
    );
    let _ = nav.reload(NavigateOptions::default(), |_| {});
    let _ = nav.back(|_| {});
    let _ = nav.forward(|_| {});
}

fn fuzz_client_hints_shields(c: &mut ByteCursor<'_>) {
    // 1. Accept-CH + Permissions-Policy parsing & ancestor chain evaluation.
    let origin_str = c.next_string(64);
    let _ = HintsOrigin::parse(&origin_str);
    let _ = ClientHint::from_header_name(&c.next_string(32));

    let doc_origin = HintsOrigin::parse("https://app.example.com").unwrap();
    let cross_origin = HintsOrigin::parse("https://cdn.example.net").unwrap();
    let http_origin = HintsOrigin::parse("http://insecure.example.com").unwrap();

    let mut accept_ch = AcceptChStore::new(16);
    let ch_hdr = c.next_string(128);
    let _ = accept_ch.record_accept_ch(&doc_origin, &ch_hdr);
    let _ = accept_ch.record_accept_ch(&cross_origin, &ch_hdr);
    let _ = accept_ch.opted_in_hints(&doc_origin);

    let pp_hdr = c.next_string(128);
    let policy = PermissionsPolicy::parse(&pp_hdr);
    let _ = policy.is_allowed(PolicyFeature::Camera, &doc_origin, &cross_origin);
    let _ = policy.is_explicitly_delegated(PolicyFeature::ChUaPlatformVersion, &doc_origin, &cross_origin);

    let chain = [
        FramePolicyContext::new(doc_origin.clone(), policy.clone()),
        FramePolicyContext::new(cross_origin.clone(), PermissionsPolicy::parse(&c.next_string(64)))
            .with_container_allow(policy.clone()),
    ];
    let _ = PermissionsPolicy::evaluate_ancestor_chain(PolicyFeature::Geolocation, &chain);

    // 2. User-Agent Client Hints & Strict Shield high-entropy suppression invariant.
    let hints = UserAgentHints::default();
    let _ = hints.build_request_headers(&doc_origin, &cross_origin, &accept_ch, Some(&policy));

    let mut opted_store = AcceptChStore::new(16);
    let _ = opted_store.record_accept_ch(
        &doc_origin,
        "Sec-CH-UA-Arch, Sec-CH-UA-Model, Sec-CH-UA-Platform-Version, Sec-CH-UA-Full-Version-List, Sec-CH-UA-Bitness",
    );
    let strict_headers = hints.build_request_headers_with_shield(
        &doc_origin,
        &doc_origin,
        &opted_store,
        None,
        ShieldLevel::Strict,
    );
    for high in ClientHint::HIGH_ENTROPY {
        assert!(
            !strict_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(high.header_name())),
            "ShieldLevel::Strict must withhold high-entropy hint {}",
            high.header_name()
        );
    }
    let http_headers = hints.build_request_headers_with_shield(
        &doc_origin,
        &http_origin,
        &opted_store,
        None,
        ShieldLevel::Standard,
    );
    for high in ClientHint::HIGH_ENTROPY {
        assert!(
            !http_headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(high.header_name())),
            "insecure HTTP origin must never receive high-entropy hint {}",
            high.header_name()
        );
    }

    // 3. FingerprintShield canvas/audio/hardware/font defenses.
    let level = match c.next_u8() % 3 {
        0 => ShieldLevel::Off,
        1 => ShieldLevel::Standard,
        _ => ShieldLevel::Strict,
    };
    let shield = FingerprintShield::new(level, c.next_u64());
    let mut rgba = vec![128u8; 64];
    let _ = shield.perturb_canvas_rgba("https://app.example.com", 4, 4, &mut rgba);
    let mut audio = vec![0.25f32; 32];
    let _ = shield.perturb_audio_buffer("https://app.example.com", 0, &mut audio);
    for &s in &audio {
        assert!(s.is_finite(), "perturbed audio sample must remain finite");
    }
    let _ = shield.bucket_hardware_concurrency(u32::from(c.next_u8()));
    let _ = shield.bucket_device_memory_gib(u32::from(c.next_u8()));
    let _ = shield.filter_local_fonts(&["sans-serif", "Inter", "CustomSecretFont"]);
}

fn fuzz_oauth_auth_flow(c: &mut ByteCursor<'_>) {
    // 1. PKCE S256 validation, generation, and verification invariants.
    let verifier_in = c.next_string(140);
    let _ = validate_pkce_verifier(&verifier_in);
    let _ = generate_pkce_s256(&verifier_in);
    let entropy = c.next_bytes(48);
    let _ = generate_pkce_s256_from_entropy(entropy);

    let mut fixed_entropy = [0u8; 32];
    for (i, b) in fixed_entropy.iter_mut().enumerate() {
        *b = c.next_u8().wrapping_add(i as u8);
    }
    let pkce = generate_pkce_s256_from_entropy(&fixed_entropy).unwrap();
    assert!(
        verify_pkce_s256(pkce.code_verifier(), &pkce.code_challenge),
        "generated PKCE S256 verifier must verify against its own challenge"
    );
    let mut tampered = pkce.code_verifier().to_string();
    let flip = if tampered.ends_with('a') { 'b' } else { 'a' };
    tampered.pop();
    tampered.push(flip);
    assert!(
        !verify_pkce_s256(&tampered, &pkce.code_challenge),
        "tampered PKCE S256 verifier must fail verification"
    );

    // 2. Origin & redirect URI validation.
    let _ = HttpsOrigin::parse(&c.next_string(64));
    let _ = is_valid_https_url(&c.next_string(64));
    let _ = is_valid_redirect_uri(&c.next_string(64));

    // 3. OAuthFlowManager + one-shot state replay refusal invariant.
    let mut mgr = OAuthFlowManager::new();
    let fuzzed_req = OAuthRequest::new(
        c.next_string(32),
        c.next_string(64),
        c.next_string(64),
        vec![String::from("openid"), String::from("profile")],
        c.next_string(32),
        Some(c.next_string(32)),
        &pkce,
    );
    let _ = mgr.begin_flow(fuzzed_req, 1_000);

    let valid_state = format!("state-{:016x}-csrf", c.next_u64());
    let valid_nonce = format!("nonce-{:016x}-oidc", c.next_u64());
    let valid_req = OAuthRequest::new(
        "sexos-web-client",
        "https://idp.example.com/oauth2/authorize",
        "https://app.example.com/oauth/callback",
        vec![String::from("openid"), String::from("email")],
        valid_state.clone(),
        Some(valid_nonce.clone()),
        &pkce,
    );
    mgr.begin_flow(valid_req, 10_000).unwrap();

    let cb = OAuthCallback {
        state: valid_state,
        code: Some(String::from("auth-code-xyz-123")),
        error: None,
        error_description: None,
        redirect_uri: String::from("https://app.example.com/oauth/callback"),
        id_token_nonce: Some(valid_nonce),
    };
    let verified = mgr.complete_callback(&cb, 10_500);
    assert!(
        verified.is_ok(),
        "valid first OAuth callback must succeed, got {:?}",
        verified
    );
    let replay = mgr.complete_callback(&cb, 10_600);
    assert_eq!(
        replay,
        Err(OAuthError::StateReplayed),
        "replayed OAuth callback state must be refused with StateReplayed"
    );
    let _ = mgr.prune_expired(1_000_000);

    // 4. FedCM Broker & CredentialVault origin-scoped operations.
    let mut broker = FedCmBroker::new();
    let _ = broker.register_provider_accounts(
        "https://idp.example.com",
        vec![FedCmAccount {
            account_id: String::from("acct-1"),
            email: String::from("user@example.com"),
            name: String::from("User"),
            given_name: None,
            picture_url: None,
            approved_clients: vec![String::from("client-1")],
        }],
    );
    let fedcm_req = FedCmRequest {
        rp_origin: String::from("https://app.example.com"),
        provider: IdentityProviderConfig {
            idp_origin: String::from("https://idp.example.com"),
            config_url: String::from("https://idp.example.com/fedcm.json"),
            client_id: String::from("client-1"),
            nonce: Some(String::from("fedcm-nonce-0123456789")),
            login_hint: None,
        },
        mediation: match c.next_u8() % 3 {
            0 => CredentialMediation::Silent,
            1 => CredentialMediation::Optional,
            _ => CredentialMediation::Required,
        },
        auto_reauthn: c.next_bool(),
    };
    let _ = broker.candidate_accounts(&fedcm_req);
    let consent = if c.next_bool() {
        FedCmConsent::UserApproved {
            account_id: String::from("acct-1"),
        }
    } else {
        FedCmConsent::Denied
    };
    let _ = broker.request_token(&fedcm_req, Some(&consent));

    let mut vault = CredentialVault::new();
    let _ = vault.store(
        "https://app.example.com",
        c.next_string(24),
        CredentialKind::Password {
            username: c.next_string(24),
            password: c.next_string(24),
        },
        20_000,
    );
    let _ = vault.get("https://app.example.com", CredentialMediation::Optional, c.next_bool());
    let _ = vault.prevent_silent_access("https://app.example.com");
    let _ = vault.remove("https://app.example.com", "nonexistent");
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 5 {
        0 => fuzz_oopif_isolation(&mut cursor),
        1 => fuzz_spa_navigation(&mut cursor),
        2 => fuzz_client_hints_shields(&mut cursor),
        3 => fuzz_oauth_auth_flow(&mut cursor),
        _ => {
            fuzz_oopif_isolation(&mut cursor);
            fuzz_spa_navigation(&mut cursor);
            fuzz_client_hints_shields(&mut cursor);
            fuzz_oauth_auth_flow(&mut cursor);
        }
    }
});
