// SPDX-License-Identifier: GPL-3.0-only
//! Formal Browser Origin-Isolation & Security Invariant Proofs (W22-L7).
//!
//! Machine-checked integration proofs covering the five core browser security
//! boundaries in `sex-web`:
//! 1. **SXCH Cinema Handoff Origin-Isolation Proof** (`cinema_handoff`)
//! 2. **Autofill/Passkey Zero-Leakage Proof** (`autofill_passkey`)
//! 3. **Privacy Shields v2 Determinism & Isolation Proof** (`privacy_shields`)
//! 4. **WebAuthn Monotonic SignCount & RP ID Proof** (`webauthn`)
//! 5. **Fetch CORS & Forbidden Header Proof** (`fetch_streams`)

use sex_web::autofill_passkey::{
    has_non_ascii_host, has_punycode_label, AutofillController, AutofillError, AutofillFillOutcome,
    AutofillFillRequest, AutofillPolicy, FormFieldDescriptor, FormFieldKind, PasswordCredential,
    PhishingWarning,
};
use sex_web::cinema_handoff::{
    decode_cinema_handoff, encode_cinema_handoff, CinemaHandoffPayload, HandoffError,
    HandoffSecurityScope, StreamFormat, SXCH_MAGIC, SXCH_VERSION_V1,
};
use sex_web::fetch_streams::{
    is_forbidden_method, is_forbidden_request_header, CorsMode, CredentialsMode, FetchApiError,
    FetchRequest, FetchResponse, HeaderGuard, Headers, HeadersError,
};
use sex_web::privacy_shields::{
    etld_plus_one, FingerprintGuard, FingerprintSurface, PrivacyShields, RedirectHop,
    ShieldConfig, ShieldLevel, ShieldRequestDecision, DEFAULT_BOUNCE_GRACE_MS,
    DEFAULT_CNAME_TRACKER_RULES,
};
use sex_web::webauthn::{
    rp_id_hash, validate_rp_id, verify_sign_count, AuthenticatorData, AuthenticatorFlags,
    AuthenticatorSelectionCriteria, CoseAlgorithm, PasskeyVault,
    PublicKeyCredentialCreationOptions, PublicKeyCredentialParameters,
    PublicKeyCredentialRequestOptions, PublicKeyCredentialRpEntity,
    PublicKeyCredentialUserEntity, ResidentKeyRequirement, UserVerificationRequirement,
    WebAuthnError, FLAG_BE, FLAG_BS, FLAG_UP, FLAG_UV,
};

// ===========================================================================
// Helpers
// ===========================================================================

/// Crafts a raw `SXCH` v1 wire packet with a valid FNV-1a 32-bit checksum
/// WITHOUT running `payload.validate()`, simulating a hostile/compromised IPC
/// peer attempting to smuggle invalid origins, schemes, or CRLF headers past
/// `decode_cinema_handoff`.
fn craft_unvalidated_sxch_packet(
    stream_url: &str,
    origin: &str,
    referrer: Option<&str>,
    cookie_token: Option<&str>,
) -> Vec<u8> {
    let mut flags: u8 = 0;
    if referrer.is_some() {
        flags |= 1 << 3;
    }
    if cookie_token.is_some() {
        flags |= 1 << 4;
    }

    let mut buf = Vec::with_capacity(128);
    buf.extend_from_slice(&SXCH_MAGIC);
    buf.push(SXCH_VERSION_V1);
    buf.push(flags);
    buf.push(StreamFormat::Hls.to_u8());
    buf.push(0u8); // reserved
    buf.extend_from_slice(&12_345u64.to_le_bytes()); // position_ms
    buf.extend_from_slice(&1_000u32.to_le_bytes()); // playback_rate_milli (1.0x)

    let write_s = |out: &mut Vec<u8>, s: &str| {
        let len = u16::try_from(s.len()).expect("test string fits in u16");
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    };

    write_s(&mut buf, stream_url);
    write_s(&mut buf, "Proof Stream"); // title
    buf.extend_from_slice(&0u16.to_le_bytes()); // 0 chapters
    write_s(&mut buf, origin);
    if let Some(r) = referrer {
        write_s(&mut buf, r);
    }
    if let Some(c) = cookie_token {
        write_s(&mut buf, c);
    }

    // Compute valid FNV-1a 32-bit checksum so decode reaches security validation.
    let mut h: u32 = 0x811c_9dc5;
    for &b in &buf {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    buf.extend_from_slice(&h.to_le_bytes());
    buf
}

fn sample_cose_key() -> Vec<u8> {
    // Minimal valid CBOR map `{1: 2, 3: -7}` (EC2 / ES256).
    vec![0xA2, 0x01, 0x02, 0x03, 0x26]
}

fn sample_creation_opts(rp_id: Option<&str>, user_name: &str) -> PublicKeyCredentialCreationOptions {
    PublicKeyCredentialCreationOptions {
        rp: PublicKeyCredentialRpEntity {
            id: rp_id.map(String::from),
            name: "Proof RP".into(),
        },
        user: PublicKeyCredentialUserEntity {
            id: user_name.as_bytes().to_vec(),
            name: user_name.into(),
            display_name: user_name.into(),
        },
        challenge: vec![0x5Au8; 32],
        pub_key_cred_params: vec![PublicKeyCredentialParameters {
            alg: CoseAlgorithm::Es256,
        }],
        timeout_ms: Some(30_000),
        exclude_credentials: Vec::new(),
        authenticator_selection: AuthenticatorSelectionCriteria {
            resident_key: ResidentKeyRequirement::Required,
            user_verification: UserVerificationRequirement::Preferred,
        },
    }
}

fn sample_request_opts(rp_id: Option<&str>) -> PublicKeyCredentialRequestOptions {
    PublicKeyCredentialRequestOptions {
        challenge: vec![0xA5u8; 32],
        timeout_ms: Some(30_000),
        rp_id: rp_id.map(String::from),
        allow_credentials: Vec::new(),
        user_verification: UserVerificationRequirement::Preferred,
    }
}

fn sample_password_cred(id: &str, origin: &str, user: &str) -> PasswordCredential {
    PasswordCredential {
        id: id.into(),
        origin: origin.into(),
        username: user.into(),
        password: "S3cur3!ProofPassword".into(),
        display_name: "Proof Account".into(),
        totp_code: Some("482910".into()),
        last_used_ms: 10_000,
        use_count: 3,
        pinned: false,
    }
}

fn build_autofill_controller_with_bank_creds() -> AutofillController {
    let mut ctrl = AutofillController::new();
    ctrl.add_password(sample_password_cred(
        "pw-bank",
        "https://bank.example",
        "alice@bank.example",
    ))
    .expect("store bank password");
    let opts = sample_creation_opts(Some("bank.example"), "alice@bank.example");
    ctrl.passkey_vault_mut()
        .register(
            "https://bank.example",
            &opts,
            vec![0xDE, 0xAD, 0xBE, 0xEF],
            sample_cose_key(),
            [0x11; 16],
            true,
            10_000,
        )
        .expect("store bank passkey");
    ctrl
}

fn alternating_ascii_case(s: &str) -> String {
    s.chars()
        .enumerate()
        .map(|(i, c)| {
            if i % 2 == 0 {
                c.to_ascii_lowercase()
            } else {
                c.to_ascii_uppercase()
            }
        })
        .collect()
}

// ===========================================================================
// 1. SXCH Cinema Handoff Origin-Isolation Proof
// ===========================================================================

#[test]
fn proof_sxch_rejects_cross_origin_cookies_on_encode_and_decode() {
    let cross_origin_cases = [
        ("https://cdn-a.video.example/live.m3u8", "https://cdn-b.video.example"),
        ("https://video.example/live.m3u8", "https://sub.video.example"),
        ("https://video.example:8443/live.m3u8", "https://video.example"),
        ("https://video.example/live.m3u8", "https://evil.attacker.com"),
    ];

    for (stream_url, scope_origin) in cross_origin_cases {
        let mut payload = CinemaHandoffPayload::new(stream_url, StreamFormat::Hls, 1_500)
            .expect("valid stream_url");
        payload.security_scope = HandoffSecurityScope::new(
            scope_origin,
            None,
            Some("session=secret_token_xyz".into()),
        );

        assert_eq!(
            encode_cinema_handoff(&payload),
            Err(HandoffError::CrossOriginTokenLeakage),
            "encode must reject cross-origin cookie for {stream_url} vs {scope_origin}"
        );

        let raw = craft_unvalidated_sxch_packet(
            stream_url,
            scope_origin,
            None,
            Some("session=secret_token_xyz"),
        );
        assert_eq!(
            decode_cinema_handoff(&raw),
            Err(HandoffError::CrossOriginTokenLeakage),
            "decode must reject cross-origin cookie for {stream_url} vs {scope_origin}"
        );
    }
}

#[test]
fn proof_sxch_rejects_cross_origin_referrers_on_encode_and_decode() {
    // Case A: scope origin matches stream, but referrer belongs to a different origin.
    let bad_referrers = [
        "https://evil.example/watch?v=1",
        "https://sub.stream.example/watch?v=1",
        "https://stream.example:9443/watch?v=1",
        "http://stream.example/watch?v=1",
    ];
    for bad_ref in bad_referrers {
        let mut payload =
            CinemaHandoffPayload::new("https://stream.example/master.m3u8", StreamFormat::Hls, 0)
                .expect("valid stream");
        payload.security_scope.referrer = Some(bad_ref.into());

        assert_eq!(
            encode_cinema_handoff(&payload),
            Err(HandoffError::CrossOriginReferrer),
            "encode must reject cross-origin referrer {bad_ref}"
        );

        let raw = craft_unvalidated_sxch_packet(
            "https://stream.example/master.m3u8",
            "https://stream.example",
            Some(bad_ref),
            None,
        );
        assert_eq!(
            decode_cinema_handoff(&raw),
            Err(HandoffError::CrossOriginReferrer),
            "decode must reject cross-origin referrer {bad_ref}"
        );
    }

    // Case B: scope origin differs from stream origin while carrying a referrer (no cookie).
    let mut payload =
        CinemaHandoffPayload::new("https://cdn.example/v.mp4", StreamFormat::Progressive, 0)
            .expect("valid stream");
    payload.security_scope = HandoffSecurityScope::new(
        "https://origin.example",
        Some("https://origin.example/page".into()),
        None,
    );
    assert_eq!(
        encode_cinema_handoff(&payload),
        Err(HandoffError::CrossOriginReferrer)
    );
    let raw = craft_unvalidated_sxch_packet(
        "https://cdn.example/v.mp4",
        "https://origin.example",
        Some("https://origin.example/page"),
        None,
    );
    assert_eq!(
        decode_cinema_handoff(&raw),
        Err(HandoffError::CrossOriginReferrer)
    );
}

#[test]
fn proof_sxch_rejects_https_to_http_scheme_downgrades() {
    // Downgrade 1: HTTPS scope attached to HTTP stream with cookie token.
    let mut downgrade_cookie =
        CinemaHandoffPayload::new("http://media.example/video.mp4", StreamFormat::Progressive, 500)
            .expect("http url parses");
    downgrade_cookie.security_scope = HandoffSecurityScope::new(
        "https://media.example",
        Some("https://media.example/watch".into()),
        Some("sid=topsecret".into()),
    );
    assert_eq!(
        encode_cinema_handoff(&downgrade_cookie),
        Err(HandoffError::CrossOriginTokenLeakage)
    );
    let raw = craft_unvalidated_sxch_packet(
        "http://media.example/video.mp4",
        "https://media.example",
        Some("https://media.example/watch"),
        Some("sid=topsecret"),
    );
    assert_eq!(
        decode_cinema_handoff(&raw),
        Err(HandoffError::CrossOriginTokenLeakage)
    );

    // Downgrade 2: HTTPS scope attached to HTTP stream without credentials.
    let mut downgrade_bare =
        CinemaHandoffPayload::new("http://media.example/video.mp4", StreamFormat::Progressive, 500)
            .expect("http url parses");
    downgrade_bare.security_scope = HandoffSecurityScope::new("https://media.example", None, None);
    assert_eq!(
        encode_cinema_handoff(&downgrade_bare),
        Err(HandoffError::OriginMismatch)
    );
    let raw_bare = craft_unvalidated_sxch_packet(
        "http://media.example/video.mp4",
        "https://media.example",
        None,
        None,
    );
    assert_eq!(
        decode_cinema_handoff(&raw_bare),
        Err(HandoffError::OriginMismatch)
    );

    // Downgrade 3: HTTP referrer under HTTPS stream & scope.
    let mut downgrade_ref =
        CinemaHandoffPayload::new("https://media.example/video.mp4", StreamFormat::Progressive, 0)
            .expect("https url parses");
    downgrade_ref.security_scope.referrer = Some("http://media.example/watch".into());
    assert_eq!(
        encode_cinema_handoff(&downgrade_ref),
        Err(HandoffError::CrossOriginReferrer)
    );
}

#[test]
fn proof_sxch_rejects_forbidden_schemes_javascript_file_data() {
    let forbidden_urls = [
        "javascript:alert(1)",
        "JAVASCRIPT:fetch('https://evil.example')",
        "file:///etc/passwd",
        "FiLe:///Users/victim/secret.mp4",
        "data:text/html,<script>alert(1)</script>",
        "DaTa:video/mp4;base64,AAAA",
        "blob:https://video.example/uuid-1234",
        "ftp://files.example/movie.mp4",
        "about:blank",
        "ws://stream.example/live",
        "wss://stream.example/live",
    ];

    for bad_url in forbidden_urls {
        // 1. Constructor rejects forbidden stream_url.
        assert_eq!(
            CinemaHandoffPayload::new(bad_url, StreamFormat::Progressive, 0),
            Err(HandoffError::ForbiddenScheme),
            "new() must reject forbidden scheme URL {bad_url}"
        );

        // 2. Forged wire packet with forbidden stream_url.
        let raw_stream =
            craft_unvalidated_sxch_packet(bad_url, "https://video.example", None, None);
        assert_eq!(
            decode_cinema_handoff(&raw_stream),
            Err(HandoffError::ForbiddenScheme),
            "decode() must reject forbidden stream_url {bad_url}"
        );

        // 3. Forged wire packet with forbidden security_scope.origin.
        let raw_origin =
            craft_unvalidated_sxch_packet("https://video.example/v.mp4", bad_url, None, None);
        assert_eq!(
            decode_cinema_handoff(&raw_origin),
            Err(HandoffError::ForbiddenScheme),
            "decode() must reject forbidden origin {bad_url}"
        );

        // 4. Forged wire packet with forbidden referrer.
        let raw_ref = craft_unvalidated_sxch_packet(
            "https://video.example/v.mp4",
            "https://video.example",
            Some(bad_url),
            None,
        );
        assert_eq!(
            decode_cinema_handoff(&raw_ref),
            Err(HandoffError::ForbiddenScheme),
            "decode() must reject forbidden referrer {bad_url}"
        );
    }
}

#[test]
fn proof_sxch_rejects_crlf_and_nul_header_injection() {
    let injected_cookies = [
        "session=abc\r\nX-Injected: evil",
        "session=abc\nSet-Cookie: pwn=1",
        "session=abc\rHost: evil.example",
        "session=abc\0extra",
        "",
    ];

    for bad_cookie in injected_cookies {
        let mut payload =
            CinemaHandoffPayload::new("https://video.example/v.m3u8", StreamFormat::Hls, 0)
                .expect("valid stream");
        payload.security_scope.cookie_token = Some(bad_cookie.into());

        assert_eq!(
            encode_cinema_handoff(&payload),
            Err(HandoffError::InvalidHeaderValue),
            "encode must reject injected cookie {bad_cookie:?}"
        );
        let raw = craft_unvalidated_sxch_packet(
            "https://video.example/v.m3u8",
            "https://video.example",
            None,
            Some(bad_cookie),
        );
        assert_eq!(
            decode_cinema_handoff(&raw),
            Err(HandoffError::InvalidHeaderValue),
            "decode must reject injected cookie {bad_cookie:?}"
        );
    }

    let injected_referrers = [
        "https://video.example/watch\r\nCookie: stolen=1",
        "https://video.example/watch\nX-Evil: 1",
        "https://video.example/watch\r",
        "https://video.example/watch\0",
    ];
    for bad_ref in injected_referrers {
        let mut payload =
            CinemaHandoffPayload::new("https://video.example/v.m3u8", StreamFormat::Hls, 0)
                .expect("valid stream");
        payload.security_scope.referrer = Some(bad_ref.into());

        assert_eq!(
            encode_cinema_handoff(&payload),
            Err(HandoffError::InvalidHeaderValue),
            "encode must reject injected referrer {bad_ref:?}"
        );
        let raw = craft_unvalidated_sxch_packet(
            "https://video.example/v.m3u8",
            "https://video.example",
            Some(bad_ref),
            None,
        );
        assert_eq!(
            decode_cinema_handoff(&raw),
            Err(HandoffError::InvalidHeaderValue),
            "decode must reject injected referrer {bad_ref:?}"
        );
    }

    // Positive control: clean same-origin payload round-trips cleanly.
    let mut valid =
        CinemaHandoffPayload::new("https://video.example/v.m3u8", StreamFormat::Hls, 42_000)
            .expect("valid stream");
    valid.security_scope.referrer = Some("https://video.example/watch/123".into());
    valid.security_scope.cookie_token = Some("sid=clean_token_01".into());
    let encoded = encode_cinema_handoff(&valid).expect("valid payload encodes");
    let decoded = decode_cinema_handoff(&encoded).expect("valid packet decodes");
    assert_eq!(decoded, valid);
}

// ===========================================================================
// 2. Autofill/Passkey Zero-Leakage Proof
// ===========================================================================

#[test]
fn proof_autofill_never_fills_on_insecure_non_localhost_http() {
    let mut ctrl = build_autofill_controller_with_bank_creds();
    // Also add an http:// credential to prove the security gate blocks even if present.
    ctrl.add_password(sample_password_cred(
        "pw-http",
        "http://bank.example",
        "alice@bank.example",
    ))
    .expect("store http cred");

    let insecure_origins = [
        "http://bank.example",
        "http://bank.example:8080",
        "http://10.0.0.1",
        "http://192.168.1.10",
        "http://localhost.attacker.example",
        "ftp://bank.example",
        "file:///etc/passwd",
    ];

    for origin in insecure_origins {
        let pw_field = FormFieldDescriptor::visible("pw", FormFieldKind::Password, origin);
        let otp_field = FormFieldDescriptor::visible("otp", FormFieldKind::OneTimeCode, origin);
        let pk_field =
            FormFieldDescriptor::visible("user", FormFieldKind::PasskeyConditional, origin);

        let q = ctrl.query_candidates(origin, &pw_field);
        assert!(
            matches!(q, Err(AutofillError::InsecureContext | AutofillError::InvalidOrigin)),
            "query_candidates must reject insecure origin {origin}, got {q:?}"
        );

        let pw_req = AutofillFillRequest {
            top_level_origin: origin.into(),
            field: pw_field,
            user_gesture: true,
            user_verified: true,
            acknowledged_warning: true,
            now_ms: 20_000,
        };
        let r_pw = ctrl.fill_password(&pw_req, "pw-http");
        assert!(
            matches!(r_pw, Err(AutofillError::InsecureContext | AutofillError::InvalidOrigin)),
            "fill_password must reject insecure origin {origin}, got {r_pw:?}"
        );

        let otp_req = AutofillFillRequest {
            top_level_origin: origin.into(),
            field: otp_field,
            user_gesture: true,
            user_verified: true,
            acknowledged_warning: true,
            now_ms: 20_000,
        };
        let r_otp = ctrl.fill_one_time_code(&otp_req, "pw-http");
        assert!(
            matches!(r_otp, Err(AutofillError::InsecureContext | AutofillError::InvalidOrigin)),
            "fill_one_time_code must reject insecure origin {origin}, got {r_otp:?}"
        );

        let pk_req = AutofillFillRequest {
            top_level_origin: origin.into(),
            field: pk_field,
            user_gesture: true,
            user_verified: true,
            acknowledged_warning: true,
            now_ms: 20_000,
        };
        let r_pk = ctrl.fill_passkey(&pk_req, "bank.example", &[0xDE, 0xAD, 0xBE, 0xEF]);
        assert!(
            matches!(r_pk, Err(AutofillError::InsecureContext | AutofillError::InvalidOrigin)),
            "fill_passkey must reject insecure origin {origin}, got {r_pk:?}"
        );
    }

    assert_eq!(ctrl.stats().fills_completed, 0);
    assert!(ctrl.stats().blocked_insecure >= 20);

    // Localhost HTTP is permitted under default W3C Secure Contexts policy,
    // and blocked when allow_localhost_http is disabled.
    ctrl.add_password(sample_password_cred(
        "pw-local",
        "http://localhost:3000",
        "dev",
    ))
    .expect("store localhost cred");
    let local_req = AutofillFillRequest {
        top_level_origin: "http://localhost:3000".into(),
        field: FormFieldDescriptor::visible("pw", FormFieldKind::Password, "http://localhost:3000"),
        user_gesture: true,
        user_verified: true,
        acknowledged_warning: false,
        now_ms: 21_000,
    };
    assert!(matches!(
        ctrl.fill_password(&local_req, "pw-local"),
        Ok(AutofillFillOutcome::FilledText { .. })
    ));

    let mut strict_policy = AutofillPolicy::default();
    strict_policy.allow_localhost_http = false;
    ctrl.set_policy(strict_policy);
    assert_eq!(
        ctrl.fill_password(&local_req, "pw-local"),
        Err(AutofillError::InsecureContext)
    );
}

#[test]
fn proof_autofill_never_fills_cross_origin_iframes_or_form_actions() {
    let mut ctrl = build_autofill_controller_with_bank_creds();

    let cross_origin_frames = [
        "https://evil.example",
        "https://sub.bank.example",
        "https://bank.example:8443",
    ];

    for frame_origin in cross_origin_frames {
        let field = FormFieldDescriptor::visible("pw", FormFieldKind::Password, frame_origin);
        assert_eq!(
            ctrl.query_candidates("https://bank.example", &field),
            Err(AutofillError::CrossOriginFrame {
                top_level: "https://bank.example".into(),
                frame: frame_origin.into(),
            })
        );

        let req = AutofillFillRequest {
            top_level_origin: "https://bank.example".into(),
            field,
            user_gesture: true,
            user_verified: true,
            acknowledged_warning: true,
            now_ms: 20_000,
        };
        assert_eq!(
            ctrl.fill_password(&req, "pw-bank"),
            Err(AutofillError::CrossOriginFrame {
                top_level: "https://bank.example".into(),
                frame: frame_origin.into(),
            })
        );

        let pk_req = AutofillFillRequest {
            top_level_origin: "https://bank.example".into(),
            field: FormFieldDescriptor::visible(
                "user",
                FormFieldKind::PasskeyConditional,
                frame_origin,
            ),
            user_gesture: true,
            user_verified: true,
            acknowledged_warning: true,
            now_ms: 20_000,
        };
        assert_eq!(
            ctrl.fill_passkey(&pk_req, "bank.example", &[0xDE, 0xAD, 0xBE, 0xEF]),
            Err(AutofillError::CrossOriginFrame {
                top_level: "https://bank.example".into(),
                frame: frame_origin.into(),
            })
        );
    }

    // Cross-origin form `action` target must also be blocked.
    let mut exfil_field =
        FormFieldDescriptor::visible("pw", FormFieldKind::Password, "https://bank.example");
    exfil_field.form_action_origin = Some("https://collector.evil.example".into());
    let exfil_req = AutofillFillRequest {
        top_level_origin: "https://bank.example".into(),
        field: exfil_field,
        user_gesture: true,
        user_verified: true,
        acknowledged_warning: true,
        now_ms: 20_000,
    };
    assert_eq!(
        ctrl.fill_password(&exfil_req, "pw-bank"),
        Err(AutofillError::CrossOriginFormAction {
            page_origin: "https://bank.example".into(),
            action_origin: "https://collector.evil.example".into(),
        })
    );
    assert_eq!(ctrl.stats().fills_completed, 0);
}

#[test]
fn proof_autofill_never_fills_hidden_zero_opacity_or_inert_fields() {
    let mut ctrl = build_autofill_controller_with_bank_creds();

    let hidden_mutations: [(&str, fn(&mut FormFieldDescriptor)); 5] = [
        ("visible=false", |f| f.visible = false),
        ("opacity_zero=true", |f| f.opacity_zero = true),
        ("offscreen=true", |f| f.offscreen = true),
        ("readonly=true", |f| f.readonly = true),
        ("disabled=true", |f| f.disabled = true),
    ];

    for (label, mutate) in hidden_mutations {
        let mut pw_field =
            FormFieldDescriptor::visible("pw", FormFieldKind::Password, "https://bank.example");
        mutate(&mut pw_field);
        assert!(pw_field.is_hidden_or_inert(), "{label} must be hidden/inert");

        assert_eq!(
            ctrl.query_candidates("https://bank.example", &pw_field),
            Err(AutofillError::HiddenOrInertField),
            "query_candidates must reject {label}"
        );
        let pw_req = AutofillFillRequest {
            top_level_origin: "https://bank.example".into(),
            field: pw_field,
            user_gesture: true,
            user_verified: true,
            acknowledged_warning: true,
            now_ms: 20_000,
        };
        assert_eq!(
            ctrl.fill_password(&pw_req, "pw-bank"),
            Err(AutofillError::HiddenOrInertField),
            "fill_password must reject {label}"
        );

        let mut pk_field = FormFieldDescriptor::visible(
            "user",
            FormFieldKind::PasskeyConditional,
            "https://bank.example",
        );
        mutate(&mut pk_field);
        let pk_req = AutofillFillRequest {
            top_level_origin: "https://bank.example".into(),
            field: pk_field,
            user_gesture: true,
            user_verified: true,
            acknowledged_warning: true,
            now_ms: 20_000,
        };
        assert_eq!(
            ctrl.fill_passkey(&pk_req, "bank.example", &[0xDE, 0xAD, 0xBE, 0xEF]),
            Err(AutofillError::HiddenOrInertField),
            "fill_passkey must reject {label}"
        );
    }

    assert_eq!(ctrl.stats().fills_completed, 0);
    assert_eq!(ctrl.stats().blocked_hidden_field, 15);
}

#[test]
fn proof_autofill_never_fills_without_explicit_user_gesture() {
    let mut ctrl = build_autofill_controller_with_bank_creds();

    let pw_req = AutofillFillRequest {
        top_level_origin: "https://bank.example".into(),
        field: FormFieldDescriptor::visible("pw", FormFieldKind::Password, "https://bank.example"),
        user_gesture: false,
        user_verified: true,
        acknowledged_warning: true,
        now_ms: 20_000,
    };
    assert_eq!(
        ctrl.fill_password(&pw_req, "pw-bank"),
        Err(AutofillError::UserGestureRequired)
    );

    let otp_req = AutofillFillRequest {
        top_level_origin: "https://bank.example".into(),
        field: FormFieldDescriptor::visible(
            "otp",
            FormFieldKind::OneTimeCode,
            "https://bank.example",
        ),
        user_gesture: false,
        user_verified: true,
        acknowledged_warning: true,
        now_ms: 20_000,
    };
    assert_eq!(
        ctrl.fill_one_time_code(&otp_req, "pw-bank"),
        Err(AutofillError::UserGestureRequired)
    );

    let pk_req_no_gesture = AutofillFillRequest {
        top_level_origin: "https://bank.example".into(),
        field: FormFieldDescriptor::visible(
            "user",
            FormFieldKind::PasskeyConditional,
            "https://bank.example",
        ),
        user_gesture: false,
        user_verified: true,
        acknowledged_warning: true,
        now_ms: 20_000,
    };
    assert_eq!(
        ctrl.fill_passkey(&pk_req_no_gesture, "bank.example", &[0xDE, 0xAD, 0xBE, 0xEF]),
        Err(AutofillError::UserGestureRequired)
    );

    // Passkey additionally requires user verification even when user_gesture is true.
    let pk_req_no_uv = AutofillFillRequest {
        user_gesture: true,
        user_verified: false,
        ..pk_req_no_gesture
    };
    assert_eq!(
        ctrl.fill_passkey(&pk_req_no_uv, "bank.example", &[0xDE, 0xAD, 0xBE, 0xEF]),
        Err(AutofillError::UserVerificationRequired)
    );

    assert_eq!(ctrl.stats().fills_completed, 0);
    assert_eq!(ctrl.stats().blocked_no_gesture, 3);
}

#[test]
fn proof_autofill_always_flags_punycode_homoglyph_and_lookalike_domains() {
    let mut ctrl = AutofillController::new();
    ctrl.add_password(sample_password_cred("pw-paypal", "https://paypal.com", "u"))
        .expect("store paypal");
    ctrl.add_password(sample_password_cred("pw-google", "https://google.com", "u"))
        .expect("store google");

    // 1. Punycode ACE labels (`xn--`) are always flagged.
    let punycode_hosts = [
        "https://xn--pypal-4ve.com",
        "https://login.xn--bcher-kva.example",
        "https://XN--APPLE-ID.com",
    ];
    for origin in punycode_hosts {
        let host = origin.trim_start_matches("https://");
        assert!(has_punycode_label(host));
        let warnings = ctrl
            .inspect_phishing_warnings(origin)
            .expect("inspect punycode");
        assert!(
            warnings
                .iter()
                .any(|w| matches!(w, PhishingWarning::PunycodeLabel { .. })),
            "expected PunycodeLabel warning for {origin}, got {warnings:?}"
        );
    }

    // 2. Non-ASCII homoglyph hosts (Cyrillic `а` U+0430, Greek `ο` U+03BF) are flagged as BOTH
    //    NonAsciiHomoglyph and ConfusableLookalike against stored credentials.
    let cyrillic_paypal = "https://p\u{0430}ypal.com";
    assert!(has_non_ascii_host("p\u{0430}ypal.com"));
    let cyr_warnings = ctrl
        .inspect_phishing_warnings(cyrillic_paypal)
        .expect("inspect cyrillic");
    assert!(cyr_warnings
        .iter()
        .any(|w| matches!(w, PhishingWarning::NonAsciiHomoglyph { .. })));
    assert!(cyr_warnings.iter().any(|w| matches!(
        w,
        PhishingWarning::ConfusableLookalike { similar_to, .. } if similar_to == "paypal.com"
    )));

    // 3. ASCII confusable lookalikes (`paypa1.com`, `g00gle.com`, `p4ypal.com`, `paypals.com`).
    let lookalikes = [
        ("https://paypa1.com", "paypal.com"),
        ("https://p4ypal.com", "paypal.com"),
        ("https://paypals.com", "paypal.com"),
        ("https://g00gle.com", "google.com"),
    ];
    for (fake_origin, target_host) in lookalikes {
        let warnings = ctrl
            .inspect_phishing_warnings(fake_origin)
            .expect("inspect lookalike");
        assert!(
            warnings.iter().any(|w| matches!(
                w,
                PhishingWarning::ConfusableLookalike { similar_to, .. } if similar_to == target_host
            )),
            "expected ConfusableLookalike({target_host}) for {fake_origin}, got {warnings:?}"
        );

        // Even if a credential somehow exists on the lookalike origin, filling without
        // explicit warning acknowledgement MUST fail.
        ctrl.add_password(sample_password_cred("pw-fake", fake_origin, "u"))
            .expect("store fake");
        let req = AutofillFillRequest {
            top_level_origin: fake_origin.into(),
            field: FormFieldDescriptor::visible("pw", FormFieldKind::Password, fake_origin),
            user_gesture: true,
            user_verified: true,
            acknowledged_warning: false,
            now_ms: 25_000,
        };
        assert!(
            matches!(
                ctrl.fill_password(&req, "pw-fake"),
                Err(AutofillError::PhishingWarningUnacknowledged(ref ws)) if !ws.is_empty()
            ),
            "fill must be blocked until phishing warning acknowledged for {fake_origin}"
        );
    }
}

// ===========================================================================
// 3. Privacy Shields v2 Determinism & Isolation Proof
// ===========================================================================

#[test]
fn proof_fingerprint_guard_determinism_within_etld_and_isolation_across_origins() {
    let mut guard = FingerprintGuard::new([0x3C; 32]);

    // Same (session, eTLD+1) subdomains MUST produce identical seeds & jitter across all surfaces.
    let same_etld_groups: &[&[&str]] = &[
        &[
            "https://example.com/a",
            "https://www.example.com/b",
            "https://sub.deep.example.com:8443/c",
        ],
        &[
            "https://news.bbc.co.uk/world",
            "https://sport.bbc.co.uk/football",
        ],
        &[
            "https://docs.myproj.github.io/v1",
            "https://api.myproj.github.io/v2",
        ],
    ];

    let base_rgba = vec![120u8; 32 * 32 * 4];
    let base_audio = vec![0.125f32; 256];

    for group in same_etld_groups {
        let ref_site = group[0];
        let ref_canvas_seed = guard.derive_seed(ref_site, FingerprintSurface::Canvas2d);
        let ref_webgl_seed = guard.derive_seed(ref_site, FingerprintSurface::WebGl);
        let ref_audio_seed = guard.derive_seed(ref_site, FingerprintSurface::AudioContext);

        // Distinct surfaces on the same origin must have distinct seeds.
        assert_ne!(ref_canvas_seed, ref_webgl_seed);
        assert_ne!(ref_canvas_seed, ref_audio_seed);
        assert_ne!(ref_webgl_seed, ref_audio_seed);

        let mut ref_canvas = base_rgba.clone();
        let mut ref_webgl = base_rgba.clone();
        let mut ref_audio = base_audio.clone();
        let n_canvas = guard.farble_canvas_rgba(ref_site, &mut ref_canvas, 32, 32, true);
        let n_webgl = guard.farble_webgl_readback(ref_site, &mut ref_webgl, true);
        let n_audio = guard.farble_audio_samples(ref_site, &mut ref_audio, true);
        assert!(n_canvas > 0 && n_webgl > 0 && n_audio > 0);

        // Verify sub-perceptual bounded RGB L1 perturbation (<= n_perturbed) and untouched alpha.
        let mut canvas_l1 = 0usize;
        let mut webgl_l1 = 0usize;
        for px in 0..(32 * 32) {
            let b = px * 4;
            for ch in 0..3 {
                let dc = ref_canvas[b + ch].abs_diff(base_rgba[b + ch]) as usize;
                let dg = ref_webgl[b + ch].abs_diff(base_rgba[b + ch]) as usize;
                assert!(dc <= 4, "canvas channel delta {dc} exceeds sub-perceptual bound");
                assert!(dg <= 4, "webgl channel delta {dg} exceeds sub-perceptual bound");
                canvas_l1 += dc;
                webgl_l1 += dg;
            }
            assert_eq!(ref_canvas[b + 3], base_rgba[b + 3]);
            assert_eq!(ref_webgl[b + 3], base_rgba[b + 3]);
        }
        assert!(canvas_l1 > 0 && canvas_l1 <= n_canvas);
        assert!(webgl_l1 > 0 && webgl_l1 <= n_webgl);
        // Verify bounded sub-audible AudioContext jitter.
        for &s in &ref_audio {
            assert!((-1.0..=1.0).contains(&s));
            assert!((s - 0.125).abs() <= 2.0e-6);
        }

        for &peer in &group[1..] {
            assert_eq!(etld_plus_one(ref_site), etld_plus_one(peer));
            assert_eq!(
                guard.derive_seed(peer, FingerprintSurface::Canvas2d),
                ref_canvas_seed
            );
            assert_eq!(
                guard.derive_seed(peer, FingerprintSurface::WebGl),
                ref_webgl_seed
            );
            assert_eq!(
                guard.derive_seed(peer, FingerprintSurface::AudioContext),
                ref_audio_seed
            );

            let mut c = base_rgba.clone();
            let mut g = base_rgba.clone();
            let mut a = base_audio.clone();
            guard.farble_canvas_rgba(peer, &mut c, 32, 32, true);
            guard.farble_webgl_readback(peer, &mut g, true);
            guard.farble_audio_samples(peer, &mut a, true);
            assert_eq!(c, ref_canvas, "canvas jitter must match within eTLD+1");
            assert_eq!(g, ref_webgl, "webgl jitter must match within eTLD+1");
            assert_eq!(a, ref_audio, "audio jitter must match within eTLD+1");
        }
    }

    // Distinct eTLD+1 origins MUST produce pairwise-distinct seeds and farbled outputs.
    let distinct_sites = [
        "https://alpha.example.com",
        "https://beta.other.org",
        "https://alice.github.io",
        "https://bob.github.io",
        "https://site-a.co.uk",
        "https://site-b.co.uk",
    ];
    let mut canvas_outputs = Vec::new();
    let mut audio_outputs = Vec::new();
    let mut seeds = Vec::new();
    for &site in &distinct_sites {
        seeds.push(guard.derive_seed(site, FingerprintSurface::Canvas2d));
        let mut c = base_rgba.clone();
        let mut a = base_audio.clone();
        guard.farble_canvas_rgba(site, &mut c, 32, 32, false);
        guard.farble_audio_samples(site, &mut a, false);
        assert_ne!(c, base_rgba);
        assert_ne!(a, base_audio);
        canvas_outputs.push(c);
        audio_outputs.push(a);
    }
    for i in 0..distinct_sites.len() {
        for j in (i + 1)..distinct_sites.len() {
            assert_ne!(seeds[i], seeds[j], "seeds must differ across eTLD+1");
            assert_ne!(
                canvas_outputs[i], canvas_outputs[j],
                "canvas farbling must differ across eTLD+1"
            );
            assert_ne!(
                audio_outputs[i], audio_outputs[j],
                "audio farbling must differ across eTLD+1"
            );
        }
    }

    // Session rotation breaks cross-session linkability for the same origin.
    let pre_rot = guard.derive_seed("https://alpha.example.com", FingerprintSurface::Canvas2d);
    guard.rotate_session([0xC3; 32]);
    let post_rot = guard.derive_seed("https://alpha.example.com", FingerprintSurface::Canvas2d);
    assert_ne!(pre_rot, post_rot);
}

#[test]
fn proof_privacy_shields_catches_cname_cloaked_trackers_and_bounce_chains() {
    let mut shields = PrivacyShields::new(ShieldLevel::Standard, [0x77; 32]);

    // 1. Every built-in CNAME-cloaking tracker rule is caught behind a first-party subdomain.
    for &tracker_domain in DEFAULT_CNAME_TRACKER_RULES {
        let cloaked_cname = format!("fp-id.{tracker_domain}");
        let decision = shields.check_request_with_cname(
            "https://telemetry.shop.example/v1/event",
            &["edge.shop.example", &cloaked_cname],
            Some("https://www.shop.example/checkout"),
        );
        assert_eq!(
            decision,
            ShieldRequestDecision::BlockedCnameCloak {
                request_host: "telemetry.shop.example".into(),
                cloaked_target: cloaked_cname,
            },
            "CNAME cloak to {tracker_domain} must be blocked"
        );
        assert!(decision.is_blocked());
    }
    assert_eq!(
        shields.stats().cname_cloaks_blocked,
        DEFAULT_CNAME_TRACKER_RULES.len() as u64
    );

    // Same-eTLD+1 CNAME is never misclassified as cloaking.
    let benign = shields.check_request_with_cname(
        "https://static.shop.example/bundle.js",
        &["assets-v2.shop.example"],
        Some("https://www.shop.example/"),
    );
    assert_eq!(benign, ShieldRequestDecision::Allow);

    // 2. Bounce-tracking redirect chain detection & ephemeral storage purge.
    shields.record_user_interaction("https://idp.trusted-sso.example/auth", 500);
    let hops = vec![
        RedirectHop {
            host: "article.publisher.example".into(),
            had_storage_access: true,
            had_user_interaction: true,
        },
        // Stateful bounce tracker #1 (no interaction) -> MUST be flagged.
        RedirectHop {
            host: "r.bounce-one.net".into(),
            had_storage_access: true,
            had_user_interaction: false,
        },
        // Stateless redirector (no storage access) -> NOT flagged.
        RedirectHop {
            host: "go.stateless-link.org".into(),
            had_storage_access: false,
            had_user_interaction: false,
        },
        // Previously user-interacted SSO -> NOT flagged.
        RedirectHop {
            host: "idp.trusted-sso.example".into(),
            had_storage_access: true,
            had_user_interaction: false,
        },
        // Stateful bounce tracker #2 (no interaction) -> MUST be flagged.
        RedirectHop {
            host: "track.bounce-two.io".into(),
            had_storage_access: true,
            had_user_interaction: false,
        },
        RedirectHop {
            host: "store.destination.example".into(),
            had_storage_access: true,
            had_user_interaction: false,
        },
    ];

    let detected_at = 10_000u64;
    let flagged = shields.inspect_redirect_chain(&hops, detected_at);
    assert_eq!(
        flagged,
        vec![String::from("bounce-one.net"), String::from("bounce-two.io")]
    );
    assert_eq!(shields.stats().bounce_trackers_detected, 2);

    // Before grace window elapses, nothing is due.
    assert!(shields
        .collect_due_storage_purges(detected_at + DEFAULT_BOUNCE_GRACE_MS - 1)
        .is_empty());

    // Direct user interaction on `bounce-one.net` exempts it from pending purge.
    shields.record_user_interaction("https://bounce-one.net/", detected_at + 1_000);

    // Once grace window elapses, only `bounce-two.io` is purged.
    let purged = shields.collect_due_storage_purges(detected_at + DEFAULT_BOUNCE_GRACE_MS);
    assert_eq!(purged, vec![String::from("bounce-two.io")]);
    assert_eq!(shields.stats().storage_purges_executed, 1);

    // In Strict mode (`bounce_grace_ms == 0`), bounce trackers are purged immediately.
    let mut strict_shields = PrivacyShields::new(ShieldLevel::Strict, [0x88; 32]);
    let strict_hops = vec![
        RedirectHop {
            host: "from.example".into(),
            had_storage_access: false,
            had_user_interaction: true,
        },
        RedirectHop {
            host: "clk.immediate-bounce.net".into(),
            had_storage_access: true,
            had_user_interaction: false,
        },
        RedirectHop {
            host: "to.example".into(),
            had_storage_access: false,
            had_user_interaction: false,
        },
    ];
    let strict_flagged = strict_shields.inspect_redirect_chain(&strict_hops, 50_000);
    assert_eq!(strict_flagged, vec![String::from("immediate-bounce.net")]);
    assert_eq!(
        strict_shields.collect_due_storage_purges(50_000),
        vec![String::from("immediate-bounce.net")]
    );
    // Sanity check ShieldConfig::strict() grace window invariant.
    assert_eq!(ShieldConfig::strict().bounce_grace_ms, 0);
}

// ===========================================================================
// 4. WebAuthn Monotonic SignCount & RP ID Proof
// ===========================================================================

#[test]
fn proof_webauthn_monotonic_sign_count_rejects_cloned_authenticator_rollback() {
    // 1. Direct mathematical invariant checks on `verify_sign_count`.
    assert_eq!(verify_sign_count(0, 0), Ok(0)); // Synced passkey without hardware counter
    assert_eq!(verify_sign_count(0, 1), Ok(1));
    assert_eq!(verify_sign_count(1, 2), Ok(2));
    assert_eq!(verify_sign_count(42, 43), Ok(43));

    for (stored, received) in [
        (1, 0),
        (1, 1),
        (10, 9),
        (10, 10),
        (10, 0),
        (u32::MAX, u32::MAX),
        (u32::MAX, u32::MAX - 1),
        (u32::MAX, 0),
    ] {
        assert_eq!(
            verify_sign_count(stored, received),
            Err(WebAuthnError::SignCountRollback { stored, received }),
            "signCount rollback ({stored} -> {received}) MUST be rejected"
        );
    }

    // 2. End-to-end PasskeyVault verification: once signCount advances, any
    //    `signCount <= previous_sign_count` is rejected and vault state is untouched.
    let mut vault = PasskeyVault::new();
    let cred_id = vec![0x01, 0x02, 0x03, 0x04, 0x05, 0x06];
    let opts = sample_creation_opts(Some("example.com"), "alice");
    vault
        .register(
            "https://login.example.com",
            &opts,
            cred_id.clone(),
            sample_cose_key(),
            [0x22; 16],
            true,
            1_000,
        )
        .expect("register passkey");

    let make_assertion = |rp: &str, flags: u8, count: u32| AuthenticatorData {
        rp_id_hash: rp_id_hash(rp),
        flags: AuthenticatorFlags(flags),
        sign_count: count,
        attested_credential_data: None,
        extensions_cbor: None,
    };

    // Advance monotonically: 0 -> 1 -> 5 -> 10.
    assert_eq!(
        vault.verify_assertion_auth_data(
            "example.com",
            &cred_id,
            &make_assertion("example.com", FLAG_UP | FLAG_UV, 1),
        ),
        Ok(1)
    );
    assert_eq!(
        vault.verify_assertion_auth_data(
            "example.com",
            &cred_id,
            &make_assertion("example.com", FLAG_UP | FLAG_UV, 5),
        ),
        Ok(5)
    );
    assert_eq!(
        vault.verify_assertion_auth_data(
            "example.com",
            &cred_id,
            &make_assertion("example.com", FLAG_UP | FLAG_UV, 10),
        ),
        Ok(10)
    );

    // Every rollback / replay count <= 10 MUST be rejected, leaving stored sign_count == 10.
    for rollback_count in [0u32, 1, 5, 9, 10] {
        assert_eq!(
            vault.verify_assertion_auth_data(
                "example.com",
                &cred_id,
                &make_assertion("example.com", FLAG_UP | FLAG_UV, rollback_count),
            ),
            Err(WebAuthnError::SignCountRollback {
                stored: 10,
                received: rollback_count,
            })
        );
        assert_eq!(
            vault.get("example.com", &cred_id).unwrap().sign_count,
            10,
            "rejected assertion must never mutate stored sign_count"
        );
    }

    // Wrong rpIdHash, missing UP flag, or invalid BS-without-BE flags must also fail.
    assert_eq!(
        vault.verify_assertion_auth_data(
            "example.com",
            &cred_id,
            &make_assertion("evil.com", FLAG_UP | FLAG_UV, 11),
        ),
        Err(WebAuthnError::RpIdMismatch)
    );
    assert_eq!(
        vault.verify_assertion_auth_data(
            "example.com",
            &cred_id,
            &make_assertion("example.com", FLAG_UV, 11),
        ),
        Err(WebAuthnError::InvalidFlags)
    );
    assert_eq!(
        vault.verify_assertion_auth_data(
            "example.com",
            &cred_id,
            &make_assertion("example.com", FLAG_UP | FLAG_BS, 11),
        ),
        Err(WebAuthnError::InvalidFlags)
    );
    // Ensure BE + BS is accepted when count strictly increases.
    assert_eq!(
        vault.verify_assertion_auth_data(
            "example.com",
            &cred_id,
            &make_assertion("example.com", FLAG_UP | FLAG_BE | FLAG_BS, 11),
        ),
        Ok(11)
    );
}

#[test]
fn proof_webauthn_enforces_strict_registrable_suffix_rp_id_rules() {
    // Valid exact same-origin & registrable parent suffix matches.
    let valid_cases = [
        ("https://example.com", None, "example.com"),
        ("https://login.example.com", Some("login.example.com"), "login.example.com"),
        ("https://auth.sub.example.com:8443", Some("example.com"), "example.com"),
        ("https://auth.sub.example.com", Some("sub.example.com"), "sub.example.com"),
        ("https://app.myorg.co.uk", Some("myorg.co.uk"), "myorg.co.uk"),
        ("http://localhost:3000", Some("localhost"), "localhost"),
        ("http://dev.localhost:8080", None, "dev.localhost"),
    ];
    for (origin, rp_id, expected) in valid_cases {
        assert_eq!(
            validate_rp_id(origin, rp_id),
            Ok(String::from(expected)),
            "expected valid RP ID for ({origin}, {rp_id:?})"
        );
    }

    // Forbidden bare TLDs & multi-label public suffixes.
    let public_suffix_attacks = [
        ("https://example.com", "com"),
        ("https://example.org", "org"),
        ("https://app.co.uk", "co.uk"),
        ("https://app.com.au", "com.au"),
        ("https://app.co.jp", "co.jp"),
        ("https://user.github.io", "github.io"),
        ("https://site.pages.dev", "pages.dev"),
        ("https://demo.vercel.app", "vercel.app"),
        ("https://demo.netlify.app", "netlify.app"),
    ];
    for (origin, bad_rp) in public_suffix_attacks {
        assert_eq!(
            validate_rp_id(origin, Some(bad_rp)),
            Err(WebAuthnError::RpIdMismatch),
            "public suffix RP ID {bad_rp} MUST be rejected for {origin}"
        );
    }

    // Partial-label suffix, sibling domain, and subdomain escalation attacks.
    let mismatch_attacks = [
        ("https://notexample.com", "example.com"),
        ("https://evil-example.com", "example.com"),
        ("https://a.example.com", "b.example.com"),
        ("https://example.com", "admin.example.com"),
        ("https://attacker.org", "victim.org"),
    ];
    for (origin, bad_rp) in mismatch_attacks {
        assert_eq!(
            validate_rp_id(origin, Some(bad_rp)),
            Err(WebAuthnError::RpIdMismatch),
            "RP ID mismatch ({origin}, {bad_rp}) MUST be rejected"
        );
    }

    // Insecure origins & IP literals.
    assert_eq!(
        validate_rp_id("http://example.com", Some("example.com")),
        Err(WebAuthnError::InsecureOrigin)
    );
    assert_eq!(
        validate_rp_id("http://localhost.evil.com", Some("localhost.evil.com")),
        Err(WebAuthnError::InsecureOrigin)
    );
    assert_eq!(
        validate_rp_id("https://127.0.0.1", Some("127.0.0.1")),
        Err(WebAuthnError::InvalidOrigin)
    );
    assert_eq!(
        validate_rp_id("https://[::1]", None),
        Err(WebAuthnError::InvalidOrigin)
    );

    // End-to-end PasskeyVault: cross-origin authentication against a registered passkey fails.
    let mut vault = PasskeyVault::new();
    vault
        .register(
            "https://login.bank.example",
            &sample_creation_opts(Some("bank.example"), "alice"),
            vec![0xAA, 0xBB],
            sample_cose_key(),
            [0x33; 16],
            true,
            1_000,
        )
        .expect("register bank.example passkey");

    // Cross-origin attacker cannot authenticate using `rp_id = "bank.example"`.
    let attack_req = sample_request_opts(Some("bank.example"));
    assert_eq!(
        vault.authenticate("https://phish-bank.example", &attack_req, None, true, 2_000),
        Err(WebAuthnError::RpIdMismatch)
    );
    // Legitimate sibling subdomain under `bank.example` succeeds and increments signCount.
    let (_, _, auth_data) = vault
        .authenticate("https://portal.bank.example", &attack_req, None, true, 2_000)
        .expect("same registrable suffix succeeds");
    assert_eq!(auth_data.sign_count, 1);
}

// ===========================================================================
// 5. Fetch CORS & Forbidden Header Proof
// ===========================================================================

#[test]
fn proof_fetch_request_guard_blocks_all_forbidden_headers_case_insensitively() {
    let forbidden_headers = [
        "Cookie",
        "Cookie2",
        "Host",
        "Origin",
        "Referer",
        "Set-Cookie",
        "Accept-Charset",
        "Accept-Encoding",
        "Access-Control-Request-Headers",
        "Access-Control-Request-Method",
        "Connection",
        "Content-Length",
        "Date",
        "DNT",
        "Expect",
        "Keep-Alive",
        "TE",
        "Trailer",
        "Transfer-Encoding",
        "Upgrade",
        "Via",
        // Sec-* prefix
        "Sec-Fetch-Site",
        "Sec-Fetch-Mode",
        "Sec-Fetch-Dest",
        "Sec-GPC",
        "Sec-CH-UA",
        "Sec-WebSocket-Key",
        "Sec-Custom-Token",
        // Proxy-* prefix
        "Proxy-Authorization",
        "Proxy-Connection",
        "Proxy-Authenticate",
        "Proxy-Custom",
    ];

    let mut headers = Headers::with_guard(HeaderGuard::Request);

    for name in forbidden_headers {
        let variants = [
            name.to_string(),
            name.to_ascii_lowercase(),
            name.to_ascii_uppercase(),
            alternating_ascii_case(name),
        ];

        for variant in &variants {
            assert!(
                is_forbidden_request_header(variant),
                "is_forbidden_request_header must return true for {variant}"
            );
            assert!(
                matches!(
                    headers.set(variant, "attacker-controlled"),
                    Err(HeadersError::ForbiddenHeader(_))
                ),
                "Headers::set must block forbidden header {variant}"
            );
            assert!(
                matches!(
                    headers.append(variant, "attacker-controlled"),
                    Err(HeadersError::ForbiddenHeader(_))
                ),
                "Headers::append must block forbidden header {variant}"
            );
            assert!(
                matches!(
                    headers.delete(variant),
                    Err(HeadersError::ForbiddenHeader(_))
                ),
                "Headers::delete must block forbidden header {variant}"
            );

            // FetchRequest::with_header inherits HeaderGuard::Request.
            let req = FetchRequest::get("https://api.example/data");
            assert!(
                matches!(
                    req.with_header(variant, "attacker-controlled"),
                    Err(FetchApiError::Header(HeadersError::ForbiddenHeader(_)))
                ),
                "FetchRequest::with_header must block forbidden header {variant}"
            );
        }
    }

    assert!(headers.is_empty(), "no forbidden header may ever be stored");

    // CRLF header value injection must also be blocked on non-forbidden headers.
    assert!(matches!(
        headers.set("X-App-Token", "ok\r\nCookie: stolen=1"),
        Err(HeadersError::InvalidValue(_))
    ));
    assert!(matches!(
        headers.set("X-App-Token", "ok\nHost: evil.example"),
        Err(HeadersError::InvalidValue(_))
    ));
    assert!(matches!(
        headers.set("X-App-Token", "ok\0nul"),
        Err(HeadersError::InvalidValue(_))
    ));

    // Response guard blocks Set-Cookie / Set-Cookie2 case-insensitively.
    let mut resp_headers = Headers::with_guard(HeaderGuard::Response);
    for sc in ["Set-Cookie", "set-cookie", "SET-COOKIE", "sEt-CoOkIe2"] {
        assert!(matches!(
            resp_headers.set(sc, "sid=1"),
            Err(HeadersError::ForbiddenHeader(_))
        ));
    }
    assert!(resp_headers.is_empty());

    // Immutable guard blocks every mutation.
    let mut imm = Headers::with_guard(HeaderGuard::Immutable);
    assert_eq!(imm.set("Accept", "*/*"), Err(HeadersError::Immutable));
}

#[test]
fn proof_fetch_cors_same_origin_preflight_and_credential_invariants() {
    // 1. Forbidden HTTP methods (CONNECT, TRACE, TRACK) rejected case-insensitively.
    for m in ["CONNECT", "connect", "TRACE", "TrAcE", "TRACK", "track"] {
        assert!(is_forbidden_method(m));
        assert!(matches!(
            FetchRequest::new(m, "https://api.example/"),
            Err(FetchApiError::ForbiddenMethod(_))
        ));
    }

    // 2. CorsMode::SameOrigin strictly rejects cross-origin targets.
    let same_origin_req = FetchRequest::get("https://api.other.example/secret")
        .with_origin("https://app.example")
        .with_mode(CorsMode::SameOrigin);
    assert!(matches!(
        same_origin_req.validate_before_send(),
        Err(FetchApiError::SameOriginViolation { .. })
    ));

    // 3. Cross-origin non-safelisted header triggers CORS preflight OPTIONS without credentials.
    let cors_req = FetchRequest::get("https://api.other.example/secret")
        .with_origin("https://app.example")
        .with_mode(CorsMode::Cors)
        .with_credentials(CredentialsMode::Include)
        .with_header("Authorization", "Bearer tok")
        .expect("Authorization is allowed under Request guard");
    assert!(cors_req.requires_preflight());
    let preflight = cors_req
        .build_preflight_request()
        .expect("preflight OPTIONS request");
    assert_eq!(preflight.method, "OPTIONS");
    assert_eq!(preflight.credentials, CredentialsMode::Omit);
    assert_eq!(
        preflight.headers.get("access-control-request-method").as_deref(),
        Some("GET")
    );
    assert_eq!(
        preflight
            .headers
            .get("access-control-request-headers")
            .as_deref(),
        Some("authorization")
    );

    // 4. CORS response validation: wildcard '*' MUST be rejected when credentials=include.
    let mut h_wild = Headers::new();
    h_wild.set("Access-Control-Allow-Origin", "*").unwrap();
    h_wild
        .set("Access-Control-Allow-Credentials", "true")
        .unwrap();
    let resp_wild = FetchResponse::new("https://api.other.example/secret", 200, h_wild, vec![]);
    assert!(matches!(
        resp_wild.validate_cors("https://app.example", CredentialsMode::Include),
        Err(FetchApiError::CorsBlocked(_))
    ));
    // Wildcard is allowed when credentials are omitted.
    assert_eq!(
        resp_wild.validate_cors("https://app.example", CredentialsMode::Omit),
        Ok(())
    );

    // 5. Missing Access-Control-Allow-Credentials: true with credentials=include MUST fail.
    let mut h_no_creds = Headers::new();
    h_no_creds
        .set("Access-Control-Allow-Origin", "https://app.example")
        .unwrap();
    let resp_no_creds =
        FetchResponse::new("https://api.other.example/secret", 200, h_no_creds, vec![]);
    assert!(matches!(
        resp_no_creds.validate_cors("https://app.example", CredentialsMode::Include),
        Err(FetchApiError::CorsBlocked(_))
    ));

    // 6. Mismatched origin MUST fail even with credentials=omit.
    assert!(matches!(
        resp_no_creds.validate_cors("https://evil.example", CredentialsMode::Omit),
        Err(FetchApiError::CorsBlocked(_))
    ));

    // 7. Exact origin + Access-Control-Allow-Credentials: true succeeds.
    let mut h_ok = Headers::new();
    h_ok.set("Access-Control-Allow-Origin", "https://app.example")
        .unwrap();
    h_ok.set("Access-Control-Allow-Credentials", "true")
        .unwrap();
    let resp_ok = FetchResponse::new("https://api.other.example/secret", 200, h_ok, vec![]);
    assert_eq!(
        resp_ok.validate_cors("https://app.example", CredentialsMode::Include),
        Ok(())
    );
}
