// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;

use sex_web::autofill_passkey::{
    has_non_ascii_host, has_punycode_label, AutofillController, AutofillFillRequest,
    AutofillPolicy, FormFieldDescriptor, FormFieldKind, PasswordCredential,
};
use sex_web::privacy_shields::{
    etld_plus_one, FingerprintGuard, FingerprintSurface, PrivacyShields, RedirectHop, ShieldConfig,
    ShieldLevel,
};
use sex_web::webauthn::{
    AuthenticatorSelectionCriteria, CoseAlgorithm, PublicKeyCredentialCreationOptions,
    PublicKeyCredentialParameters, PublicKeyCredentialRpEntity, PublicKeyCredentialUserEntity,
    ResidentKeyRequirement, UserVerificationRequirement,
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

    fn next_i16(&mut self) -> i16 {
        self.next_u16() as i16
    }

    fn next_u32(&mut self) -> u32 {
        u32::from_le_bytes([
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
            self.next_u8(),
        ])
    }

    fn next_raw_f32(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_mixed_f32(&mut self) -> f32 {
        match self.next_u8() % 7 {
            0 => 0.0,
            1 => f32::NAN,
            2 => f32::INFINITY,
            3 => f32::NEG_INFINITY,
            4 => self.next_raw_f32(),
            _ => (self.next_i16() as f32) / 16384.0,
        }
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
            let ch = match b % 30 {
                0..=25 => (b'a' + (b % 26)) as char,
                26 => '-',
                27 => '_',
                28 => '.',
                _ => '0',
            };
            s.push(ch);
        }
        s
    }
}

fn pick_origin<'a>(cur: &mut ByteCursor<'_>, arb: &'a str) -> &'a str {
    match cur.next_u8() % 12 {
        0 => "https://example.com",
        1 => "https://login.example.com:443",
        2 => "https://sub.example.com:8443",
        3 => "http://localhost:3000",
        4 => "http://app.localhost:8080",
        5 => "http://example.com",
        6 => "https://xn--pple-43d.com",
        7 => "https://examp1e.com",
        8 => "https://аpple.com",
        9 => "https://evil.test",
        10 => "javascript:alert(1)",
        _ => arb,
    }
}

fn pick_field_kind(cur: &mut ByteCursor<'_>) -> FormFieldKind {
    match cur.next_u8() % 5 {
        0 => FormFieldKind::Username,
        1 => FormFieldKind::Password,
        2 => FormFieldKind::NewPassword,
        3 => FormFieldKind::OneTimeCode,
        _ => FormFieldKind::PasskeyConditional,
    }
}

fn fuzz_autofill_passkey(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let arb_str = String::from_utf8_lossy(&raw[..raw.len().min(96)]).into_owned();
    let _ = has_punycode_label(&arb_str);
    let _ = has_non_ascii_host(&arb_str);

    let policy = AutofillPolicy {
        require_secure_context: cur.next_bool(),
        allow_localhost_http: cur.next_bool(),
        require_user_gesture: cur.next_bool(),
        block_hidden_fields: cur.next_bool(),
        block_cross_origin_frames: cur.next_bool(),
        block_cross_origin_form_action: cur.next_bool(),
        warn_on_punycode: cur.next_bool(),
        warn_on_lookalike: cur.next_bool(),
        prefer_passkeys: cur.next_bool(),
        enable_conditional_ui: cur.next_bool(),
    };
    let mut ctrl = AutofillController::with_policy(policy);
    let _ = ctrl.policy();

    // Seed password credentials (including arbitrary origins to exercise parser rejection).
    let cred_origins = [
        "https://example.com",
        "https://login.example.com",
        "http://localhost:3000",
        "https://xn--pple-43d.com",
        arb_str.as_str(),
    ];
    for (idx, &orig) in cred_origins.iter().enumerate() {
        let cred = PasswordCredential {
            id: format!("cred-{idx}"),
            origin: orig.to_string(),
            username: format!("user{idx}@example.com"),
            password: format!("pw-{idx}-{}", cur.next_ident(6)),
            display_name: cur.next_ident(10),
            totp_code: if cur.next_bool() {
                Some(format!("{:06}", cur.next_u32() % 1_000_000))
            } else {
                None
            },
            last_used_ms: cur.next_u32() as u64,
            use_count: cur.next_u16() as u32,
            pinned: cur.next_bool(),
        };
        let _ = ctrl.add_password(cred);
    }
    if cur.next_bool() {
        let _ = ctrl.remove_password("cred-4");
    }

    // Seed a resident Passkey for Conditional UI ranking tests.
    let opts = PublicKeyCredentialCreationOptions {
        rp: PublicKeyCredentialRpEntity {
            id: Some("example.com".to_string()),
            name: "Example".to_string(),
        },
        user: PublicKeyCredentialUserEntity {
            id: vec![1, 2, 3, 4],
            name: "alice@example.com".to_string(),
            display_name: "Alice".to_string(),
        },
        challenge: vec![0x42; 32],
        pub_key_cred_params: vec![PublicKeyCredentialParameters {
            alg: CoseAlgorithm::Es256,
        }],
        timeout_ms: Some(30_000),
        authenticator_selection: AuthenticatorSelectionCriteria {
            resident_key: ResidentKeyRequirement::Required,
            user_verification: UserVerificationRequirement::Required,
        },
        exclude_credentials: Vec::new(),
    };
    let cred_id = vec![0xAA, 0xBB, 0xCC, cur.next_u8()];
    let _ = ctrl.passkey_vault_mut().register(
        "https://login.example.com",
        &opts,
        cred_id.clone(),
        vec![0xA5, 0x01, 0x02],
        [0x11; 16],
        true,
        1_000,
    );
    let _ = ctrl.passkey_vault().len();

    // Run phishing warning inspection, candidate queries, and fill gates.
    let ops = 1 + (cur.next_u8() as usize % 16);
    for _ in 0..ops {
        let top_origin = pick_origin(cur, &arb_str).to_string();
        let frame_origin = if cur.next_bool() {
            top_origin.clone()
        } else {
            pick_origin(cur, &arb_str).to_string()
        };
        let form_action = if cur.next_bool() {
            Some(pick_origin(cur, &arb_str).to_string())
        } else {
            None
        };

        let _ = ctrl.inspect_phishing_warnings(&top_origin);

        let mut field = FormFieldDescriptor::visible(
            cur.next_ident(8),
            pick_field_kind(cur),
            frame_origin,
        );
        field.visible = cur.next_u8() % 5 != 0;
        field.offscreen = cur.next_u8() % 7 == 0;
        field.opacity_zero = cur.next_u8() % 7 == 0;
        field.readonly = cur.next_u8() % 7 == 0;
        field.disabled = cur.next_u8() % 7 == 0;
        field.form_action_origin = form_action;
        let _ = field.is_hidden_or_inert();

        let _ = ctrl.query_candidates(&top_origin, &field);

        let req = AutofillFillRequest {
            top_level_origin: top_origin,
            field,
            user_gesture: cur.next_bool(),
            user_verified: cur.next_bool(),
            acknowledged_warning: cur.next_bool(),
            now_ms: cur.next_u32() as u64,
        };
        let target_cred = format!("cred-{}", cur.next_u8() % 5);
        match cur.next_u8() % 3 {
            0 => {
                let _ = ctrl.fill_password(&req, &target_cred);
            }
            1 => {
                let _ = ctrl.fill_one_time_code(&req, &target_cred);
            }
            _ => {
                let rp = if cur.next_bool() {
                    "example.com"
                } else {
                    arb_str.as_str()
                };
                let _ = ctrl.fill_passkey(&req, rp, &cred_id);
            }
        }
    }

    if cur.next_bool() {
        ctrl.set_policy(AutofillPolicy::default());
    }
    let _ = ctrl.stats();
}

fn pick_host<'a>(cur: &mut ByteCursor<'_>, arb: &'a str) -> &'a str {
    match cur.next_u8() % 12 {
        0 => "shop.example.com",
        1 => "metrics.shop.example.com",
        2 => "shop.eulerian.net",
        3 => "analytics.omtrdc.net",
        4 => "tracker.bounce.net",
        5 => "news.co.uk",
        6 => "cdn.shop.example.com",
        7 => "ads.doubleclick.net",
        8 => "127.0.0.1:8080",
        9 => "[::1]:443",
        10 => "",
        _ => arb,
    }
}

fn fuzz_privacy_shields(raw: &[u8], cur: &mut ByteCursor<'_>) {
    let arb_str = String::from_utf8_lossy(&raw[..raw.len().min(96)]).into_owned();
    let _ = etld_plus_one(&arb_str);

    // 1. FingerprintGuard readback farbling (Canvas2D, WebGL, AudioContext).
    let secret: [u8; 32] = cur.next_array();
    let mut guard = FingerprintGuard::new(secret);
    let surfaces = [
        FingerprintSurface::Canvas2d,
        FingerprintSurface::WebGl,
        FingerprintSurface::AudioContext,
    ];
    for s in surfaces {
        let _ = guard.derive_seed(&arb_str, s);
    }

    let strict = cur.next_bool();
    let px_bytes = (cur.next_u8() as usize) % 256;
    let mut canvas_rgba = vec![cur.next_u8(); px_bytes];
    let alphas_before: Vec<u8> = canvas_rgba.chunks_exact(4).map(|c| c[3]).collect();
    let w = (cur.next_u8() as u32) % 32;
    let h = (cur.next_u8() as u32) % 32;
    let _ = guard.farble_canvas_rgba(&arb_str, &mut canvas_rgba, w, h, strict);
    let alphas_after: Vec<u8> = canvas_rgba.chunks_exact(4).map(|c| c[3]).collect();
    assert_eq!(alphas_before, alphas_after, "alpha channel must never be modified");

    let mut webgl_rgba = vec![cur.next_u8(); px_bytes];
    let gl_alphas_before: Vec<u8> = webgl_rgba.chunks_exact(4).map(|c| c[3]).collect();
    let _ = guard.farble_webgl_readback(&arb_str, &mut webgl_rgba, strict);
    let gl_alphas_after: Vec<u8> = webgl_rgba.chunks_exact(4).map(|c| c[3]).collect();
    assert_eq!(gl_alphas_before, gl_alphas_after, "webgl alpha channel must never be modified");

    let sample_len = (cur.next_u8() as usize) % 128;
    let mut samples = Vec::with_capacity(sample_len);
    for _ in 0..sample_len {
        samples.push(cur.next_mixed_f32());
    }
    let _ = guard.farble_audio_samples(&arb_str, &mut samples, strict);
    guard.rotate_session(cur.next_array());

    // 2. PrivacyShields v2 coordinator: CNAME cloaking, bounce-tracking purge, GPC headers.
    let level = match cur.next_u8() % 3 {
        0 => ShieldLevel::Standard,
        1 => ShieldLevel::Strict,
        _ => ShieldLevel::Custom(ShieldConfig {
            block_trackers: cur.next_bool(),
            unwrap_cname_cloaking: cur.next_bool(),
            farble_fingerprinting: cur.next_bool(),
            strict_farbling: cur.next_bool(),
            bounce_tracking_mitigation: cur.next_bool(),
            bounce_grace_ms: (cur.next_u16() as u64) * 100,
            send_gpc_header: cur.next_bool(),
            upgrade_https: cur.next_bool(),
            block_third_party_cookies: cur.next_bool(),
        }),
    };
    let _ = level.config();
    let mut shields = PrivacyShields::new(level, secret);
    let _ = (
        shields.default_level(),
        shields.blocker().rule_count(),
        shields.fingerprint_guard().derive_seed("example.com", FingerprintSurface::Canvas2d),
    );
    shields.fingerprint_guard_mut().rotate_session(cur.next_array());

    let mut now_ms = cur.next_u32() as u64;
    let ops = 1 + (cur.next_u8() as usize % 20);
    for _ in 0..ops {
        now_ms = now_ms.saturating_add(cur.next_u16() as u64 * 10);
        match cur.next_u8() % 7 {
            0 | 1 => {
                let req_host = pick_host(cur, &arb_str);
                let cname_len = (cur.next_u8() as usize) % 4;
                let mut cnames: Vec<&str> = Vec::with_capacity(cname_len);
                for _ in 0..cname_len {
                    cnames.push(pick_host(cur, &arb_str));
                }
                let page = if cur.next_bool() {
                    Some(pick_host(cur, &arb_str))
                } else {
                    None
                };
                let decision = shields.check_request_with_cname(req_host, &cnames, page);
                let _ = decision.is_blocked();
            }
            2 => {
                let hop_count = (cur.next_u8() as usize) % 7;
                let mut hops = Vec::with_capacity(hop_count);
                for _ in 0..hop_count {
                    hops.push(RedirectHop {
                        host: pick_host(cur, &arb_str).to_string(),
                        had_storage_access: cur.next_bool(),
                        had_user_interaction: cur.next_bool(),
                    });
                }
                let _ = shields.inspect_redirect_chain(&hops, now_ms);
            }
            3 => {
                let site = pick_host(cur, &arb_str);
                shields.record_user_interaction(site, now_ms);
            }
            4 => {
                let _ = shields.pending_storage_purges().len();
                let _ = shields.collect_due_storage_purges(now_ms);
            }
            5 => {
                let site = pick_host(cur, &arb_str);
                let _ = shields.gpc_header_for_site(site);
                let mut headers = Vec::new();
                if cur.next_bool() {
                    headers.push(("sec-gpc".to_string(), "1".to_string()));
                }
                shields.apply_privacy_headers(site, &mut headers);
            }
            _ => {
                let site = pick_host(cur, &arb_str);
                let next_lvl = match cur.next_u8() % 3 {
                    0 => ShieldLevel::Standard,
                    1 => ShieldLevel::Strict,
                    _ => ShieldLevel::Custom(ShieldConfig::standard()),
                };
                if cur.next_bool() {
                    shields.set_site_level(site, next_lvl);
                } else {
                    let _ = shields.clear_site_level(site);
                }
                shields.set_default_level(next_lvl);
                let _ = shields.effective_config(Some(site));
            }
        }
    }
    let _ = shields.stats();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 3 {
        0 => fuzz_autofill_passkey(data, &mut cur),
        1 => fuzz_privacy_shields(data, &mut cur),
        _ => {
            fuzz_autofill_passkey(data, &mut cur);
            fuzz_privacy_shields(data, &mut cur);
        }
    }
});
