// SPDX-License-Identifier: GPL-3.0-only
//! Wave 30–32 Kaleidoscope Conquest Formal Security Invariant Proof Suite (W34-L6).
//!
//! Directly verifies 5 real Wave 30–32 production Rust modules across 16 formal
//! security invariant `#[test]` proofs:
//!
//! 1. **WebCrypto (`crates/sex-js/src/webcrypto_subtle.rs`)**
//!    - Exhaustive bit-flip AES-256-GCM ciphertext / AAD / tag / IV / key tamper rejection
//!    - Plaintext buffer zeroization & tampered decrypt zero-leakage
//!    - Non-extractable `CryptoKey` export impossibility across Raw & JWK
//! 2. **HTML Clipboard Sanitizer (`crates/sex-html/src/editing_forms.rs`)**
//!    - Adversarial XSS corpus (`<script>`, nested `<scr<script>ipt>`, `on*`,
//!      `JaVaScRiPt:`, `vbscript:`, `data:text/html`, `<iframe>`, `<svg onload=...>`)
//!    - Randomized mutation fuzzing + idempotence invariant
//!    - `is_safe_href` scheme boundary & `EditableDocument::paste_html` safety
//! 3. **Web Security Policy (`crates/sex-http/src/web_security_policy.rs`)**
//!    - CORS wildcard `*` + `credentials == Include` unconditional refusal
//!    - CSP3 `'none'`, `'nonce-...'`, `'strict-dynamic'`, and `frame-ancestors` enforcement
//!    - COOP/COEP `SharedArrayBuffer` complete 18-state truth table + CORP enforcement
//!    - CHIPS `Partitioned` + `SameSite=None` `Secure` invariant enforcement
//! 4. **TLS 1.3 & RFC 6125 SAN (`crates/sex-http/src/tls13_trust_hsts.rs`)**
//!    - RFC 8446 §4.1.3 downgrade sentinel (`DOWNGRD\x01` / `DOWNGRD\x00`) unconditional refusal
//!    - Exhaustive out-of-order handshake message rejection & `Finished` MAC tamper refusal
//!    - RFC 6125 wildcard SAN boundary proofs (multi-label, apex, bare `*`, TLD, partial, IP)
//! 5. **PKU Site Isolation & OOPIF (`crates/sex-web/src/oopif_isolation.rs`)**
//!    - Cross-origin `SiteInstance` distinct PKU key & PKRU mask invariant across 1,500
//!      randomized frame create / navigate / destroy sequences
//!    - `postMessage` exact-origin mismatch zero-delivery proof (including post-navigation TOCTOU
//!      and opaque sandboxed iframes)
//!    - Hardware PKU key exhaustion refusal (never aliases cross-origin frames onto one key)
//!
//! Host-runnable standalone:
//! ```text
//! rustc --edition=2021 --test -D warnings tests/formal_kaleidoscope_conquest.rs -o /tmp/w34_l6_formal && /tmp/w34_l6_formal
//! ```

extern crate alloc;

#[allow(dead_code)]
#[path = "../crates/sex-js/src/webcrypto_subtle.rs"]
mod webcrypto_subtle;

#[allow(dead_code)]
#[path = "../crates/sex-html/src/editing_forms.rs"]
mod editing_forms;

#[allow(dead_code)]
#[path = "../crates/sex-http/src/web_security_policy.rs"]
mod web_security_policy;

#[allow(dead_code)]
#[path = "../crates/sex-http/src/tls13_trust_hsts.rs"]
mod tls13_trust_hsts;

#[allow(dead_code)]
#[path = "../crates/sex-web/src/oopif_isolation.rs"]
mod oopif_isolation;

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

    fn next_u8(&mut self) -> u8 {
        (self.next_u64() >> 56) as u8
    }

    fn range_usize(&mut self, lo: usize, hi_inclusive: usize) -> usize {
        debug_assert!(lo <= hi_inclusive);
        let span = (hi_inclusive - lo) as u64 + 1;
        lo + (self.next_u64() % span) as usize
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
// Proof Group 1: WebCrypto (`crates/sex-js/src/webcrypto_subtle.rs`)
// ============================================================================

#[test]
fn proof_webcrypto_aes256_gcm_exhaustive_bitflip_tamper_rejection() {
    use webcrypto_subtle::{aes_gcm_decrypt, aes_gcm_encrypt, CryptoError};

    let mut rng = Rng::new(0xAE52_5600_6C30_0001);
    let mut key = [0u8; 32];
    let mut iv = [0u8; 12];
    rng.fill_bytes(&mut key);
    rng.fill_bytes(&mut iv);
    let aad = b"kaleidoscope-aad-header-v1";

    for &pt_len in &[0usize, 1, 15, 16, 31, 48] {
        let pt = rng.random_vec(pt_len);
        let ct_and_tag =
            aes_gcm_encrypt(&key, &iv, aad, &pt, 128).expect("valid AES-256-GCM encryption");
        assert_eq!(ct_and_tag.len(), pt_len + 16);
        assert_eq!(
            aes_gcm_decrypt(&key, &iv, aad, &ct_and_tag, 128).expect("valid decrypt"),
            pt
        );

        // 1. Exhaustive single-bit flip over every byte of ciphertext || tag.
        for byte_idx in 0..ct_and_tag.len() {
            for bit in 0..8u8 {
                let mut tampered = ct_and_tag.clone();
                tampered[byte_idx] ^= 1u8 << bit;
                let res = aes_gcm_decrypt(&key, &iv, aad, &tampered, 128);
                assert_eq!(
                    res,
                    Err(CryptoError::OperationError),
                    "AES-256-GCM failed to reject bit-flip at ct_and_tag[{byte_idx}] bit {bit} (pt_len={pt_len})"
                );
            }
        }

        // 2. Exhaustive single-bit flip over every byte of AAD.
        for byte_idx in 0..aad.len() {
            for bit in 0..8u8 {
                let mut tampered_aad = aad.to_vec();
                tampered_aad[byte_idx] ^= 1u8 << bit;
                let res = aes_gcm_decrypt(&key, &iv, &tampered_aad, &ct_and_tag, 128);
                assert_eq!(
                    res,
                    Err(CryptoError::OperationError),
                    "AES-256-GCM failed to reject AAD bit-flip at [{byte_idx}] bit {bit}"
                );
            }
        }

        // 3. Exhaustive single-bit flip over every byte of the 96-bit IV.
        for byte_idx in 0..iv.len() {
            for bit in 0..8u8 {
                let mut tampered_iv = iv;
                tampered_iv[byte_idx] ^= 1u8 << bit;
                let res = aes_gcm_decrypt(&key, &tampered_iv, aad, &ct_and_tag, 128);
                assert_eq!(
                    res,
                    Err(CryptoError::OperationError),
                    "AES-256-GCM failed to reject IV bit-flip at [{byte_idx}] bit {bit}"
                );
            }
        }

        // 4. Truncated ciphertext shorter than tag length must fail cleanly.
        assert_eq!(
            aes_gcm_decrypt(&key, &iv, aad, &ct_and_tag[..15], 128),
            Err(CryptoError::OperationError)
        );
    }

    // 5. Exhaustive single-bit flip over every byte of the 256-bit key.
    let pt = b"top-secret-kaleidoscope-session-token";
    let ct_and_tag = aes_gcm_encrypt(&key, &iv, aad, pt, 128).unwrap();
    for byte_idx in 0..key.len() {
        for bit in 0..8u8 {
            let mut wrong_key = key;
            wrong_key[byte_idx] ^= 1u8 << bit;
            assert_eq!(
                aes_gcm_decrypt(&wrong_key, &iv, aad, &ct_and_tag, 128),
                Err(CryptoError::OperationError),
                "AES-256-GCM failed to reject wrong key at byte {byte_idx} bit {bit}"
            );
        }
    }
}

#[test]
fn proof_webcrypto_zeroize_and_tampered_decrypt_zero_leak() {
    use webcrypto_subtle::{
        aes_gcm_decrypt, aes_gcm_encrypt, ct_eq, zeroize, AesGcmParams, CryptoError,
        GenerateKeyAlgorithm, KeyUsage, SubtleCrypto,
    };

    // 1. Direct zeroize() proof across edge and non-aligned buffer lengths.
    for &len in &[0usize, 1, 7, 16, 31, 32, 64, 127, 256] {
        let mut secret = vec![0xA5u8; len];
        for (i, b) in secret.iter_mut().enumerate() {
            *b = ((i as u8).wrapping_mul(37)).wrapping_add(1);
        }
        zeroize(&mut secret);
        assert!(
            secret.iter().all(|&b| b == 0),
            "zeroize() left non-zero residue in {len}-byte buffer"
        );
    }

    // 2. Constant-time ct_eq rejects every single-bit difference and length mismatch.
    let reference = [0x5Au8; 32];
    assert!(ct_eq(&reference, &reference));
    assert!(!ct_eq(&reference, &reference[..31]));
    for i in 0..32 {
        for bit in 0..8u8 {
            let mut altered = reference;
            altered[i] ^= 1u8 << bit;
            assert!(!ct_eq(&reference, &altered));
        }
    }

    // 3. 200 randomized SubtleCrypto AES-256-GCM tamper trials: decrypt never leaks plaintext.
    let mut rng = Rng::new(0x0E40_12E0_5EED_BEEF);
    let mut seed = [0u8; 32];
    rng.fill_bytes(&mut seed);
    let mut subtle = SubtleCrypto::new(seed);
    let key = subtle
        .generate_key(
            GenerateKeyAlgorithm::AesGcm { length: 256 },
            false,
            KeyUsage::ENCRYPT | KeyUsage::DECRYPT,
        )
        .expect("generate AES-256-GCM key");

    for _ in 0..200 {
        let mut iv = [0u8; 12];
        rng.fill_bytes(&mut iv);
        let aad_len = rng.range_usize(0, 32);
        let pt_len = rng.range_usize(1, 64);
        let aad = rng.random_vec(aad_len);
        let pt = rng.random_vec(pt_len);

        let params = AesGcmParams {
            iv: &iv,
            additional_data: &aad,
            tag_length: Some(128),
        };
        let mut ct = subtle.encrypt(&params, &key, &pt).unwrap();
        assert_eq!(subtle.decrypt(&params, &key, &ct).unwrap(), pt);

        // Tamper a random byte in ciphertext or tag; must return OperationError (plaintext zeroized).
        let pos = rng.range_usize(0, ct.len() - 1);
        let mask = 1u8 << (rng.range_usize(0, 7) as u8);
        ct[pos] ^= mask;
        assert_eq!(
            subtle.decrypt(&params, &key, &ct),
            Err(CryptoError::OperationError)
        );
    }

    // 4. Empty IV is unconditionally rejected by both encrypt and decrypt.
    let raw_key = [0x11u8; 32];
    assert_eq!(
        aes_gcm_encrypt(&raw_key, &[], b"aad", b"pt", 128),
        Err(CryptoError::OperationError)
    );
    assert_eq!(
        aes_gcm_decrypt(&raw_key, &[], b"aad", &[0u8; 32], 128),
        Err(CryptoError::OperationError)
    );
}

#[test]
fn proof_webcrypto_non_extractable_key_export_impossibility() {
    use webcrypto_subtle::{
        base64url_encode, AesGcmParams, CryptoError, DeriveBitsAlgorithm, GenerateKeyAlgorithm,
        HashAlgorithm, HkdfParams, ImportKeyAlgorithm, JwkKey, KeyData, KeyFormat, KeyUsage,
        SubtleCrypto,
    };

    let mut subtle = SubtleCrypto::new([0x42u8; 32]);

    // 1. Generated non-extractable keys across AES-128-GCM, AES-256-GCM, and HMAC-SHA256/384/512.
    let generated_keys = [
        subtle
            .generate_key(
                GenerateKeyAlgorithm::AesGcm { length: 128 },
                false,
                KeyUsage::ENCRYPT | KeyUsage::DECRYPT,
            )
            .unwrap(),
        subtle
            .generate_key(
                GenerateKeyAlgorithm::AesGcm { length: 256 },
                false,
                KeyUsage::ENCRYPT | KeyUsage::DECRYPT,
            )
            .unwrap(),
        subtle
            .generate_key(
                GenerateKeyAlgorithm::Hmac {
                    hash: HashAlgorithm::Sha256,
                    length: None,
                },
                false,
                KeyUsage::SIGN | KeyUsage::VERIFY,
            )
            .unwrap(),
        subtle
            .generate_key(
                GenerateKeyAlgorithm::Hmac {
                    hash: HashAlgorithm::Sha384,
                    length: Some(384),
                },
                false,
                KeyUsage::SIGN | KeyUsage::VERIFY,
            )
            .unwrap(),
        subtle
            .generate_key(
                GenerateKeyAlgorithm::Hmac {
                    hash: HashAlgorithm::Sha512,
                    length: Some(512),
                },
                false,
                KeyUsage::SIGN | KeyUsage::VERIFY,
            )
            .unwrap(),
    ];

    for key in &generated_keys {
        assert!(!key.extractable());
        assert_eq!(
            subtle.export_key(KeyFormat::Raw, key),
            Err(CryptoError::InvalidAccessError),
            "Non-extractable generated key must NEVER export as Raw"
        );
        assert_eq!(
            subtle.export_key(KeyFormat::Jwk, key),
            Err(CryptoError::InvalidAccessError),
            "Non-extractable generated key must NEVER export as JWK"
        );
    }

    // 2. Imported non-extractable keys via Raw (AesGcm, Hmac, Hkdf, Pbkdf2) and JWK.
    let raw_32 = vec![0x7Au8; 32];
    let imp_aes_raw = subtle
        .import_key(
            KeyData::Raw(raw_32.clone()),
            ImportKeyAlgorithm::AesGcm,
            false,
            KeyUsage::ENCRYPT | KeyUsage::DECRYPT,
        )
        .unwrap();
    let imp_hmac_raw = subtle
        .import_key(
            KeyData::Raw(raw_32.clone()),
            ImportKeyAlgorithm::Hmac {
                hash: HashAlgorithm::Sha256,
            },
            false,
            KeyUsage::SIGN | KeyUsage::VERIFY,
        )
        .unwrap();
    let imp_hkdf = subtle
        .import_key(
            KeyData::Raw(raw_32.clone()),
            ImportKeyAlgorithm::Hkdf,
            false,
            KeyUsage::DERIVE_BITS,
        )
        .unwrap();
    let imp_pbkdf2 = subtle
        .import_key(
            KeyData::Raw(b"correct-horse-battery-staple".to_vec()),
            ImportKeyAlgorithm::Pbkdf2,
            false,
            KeyUsage::DERIVE_BITS,
        )
        .unwrap();
    let jwk_non_ext = JwkKey {
        kty: "oct".to_string(),
        k: base64url_encode(&raw_32),
        alg: Some("A256GCM".to_string()),
        ext: Some(false),
        key_ops: Some(vec!["encrypt".to_string(), "decrypt".to_string()]),
    };
    let imp_aes_jwk = subtle
        .import_key(
            KeyData::Jwk(jwk_non_ext.clone()),
            ImportKeyAlgorithm::AesGcm,
            false,
            KeyUsage::ENCRYPT | KeyUsage::DECRYPT,
        )
        .unwrap();

    for key in [&imp_aes_raw, &imp_hmac_raw, &imp_hkdf, &imp_pbkdf2, &imp_aes_jwk] {
        assert!(!key.extractable());
        assert_eq!(
            subtle.export_key(KeyFormat::Raw, key),
            Err(CryptoError::InvalidAccessError)
        );
        assert_eq!(
            subtle.export_key(KeyFormat::Jwk, key),
            Err(CryptoError::InvalidAccessError)
        );
    }

    // 3. Attempting to escalate `ext: false` JWK or HKDF/PBKDF2 to `extractable = true` MUST fail.
    assert_eq!(
        subtle
            .import_key(
                KeyData::Jwk(jwk_non_ext),
                ImportKeyAlgorithm::AesGcm,
                true,
                KeyUsage::ENCRYPT,
            )
            .unwrap_err(),
        CryptoError::DataError
    );
    assert_eq!(
        subtle
            .import_key(
                KeyData::Raw(raw_32.clone()),
                ImportKeyAlgorithm::Hkdf,
                true,
                KeyUsage::DERIVE_BITS,
            )
            .unwrap_err(),
        CryptoError::InvalidAccessError
    );
    assert_eq!(
        subtle
            .import_key(
                KeyData::Raw(raw_32),
                ImportKeyAlgorithm::Pbkdf2,
                true,
                KeyUsage::DERIVE_BITS,
            )
            .unwrap_err(),
        CryptoError::InvalidAccessError
    );

    // 4. Non-extractable keys remain functional for permitted operations while staying unexportable.
    let iv = [0x99u8; 12];
    let params = AesGcmParams {
        iv: &iv,
        additional_data: b"ctx",
        tag_length: Some(128),
    };
    let ct = subtle.encrypt(&params, &imp_aes_raw, b"hello").unwrap();
    assert_eq!(subtle.decrypt(&params, &imp_aes_raw, &ct).unwrap(), b"hello");

    let derived = subtle
        .derive_bits(
            &DeriveBitsAlgorithm::Hkdf(HkdfParams {
                hash: HashAlgorithm::Sha256,
                salt: b"salt",
                info: b"info",
            }),
            &imp_hkdf,
            256,
        )
        .unwrap();
    assert_eq!(derived.len(), 32);
    assert_eq!(
        subtle.export_key(KeyFormat::Raw, &imp_hkdf),
        Err(CryptoError::InvalidAccessError)
    );
}

// ============================================================================
// Proof Group 2: HTML Sanitizer (`crates/sex-html/src/editing_forms.rs`)
// ============================================================================

/// Structural XSS security oracle for sanitized HTML output.
///
/// Parses every `<...>` tag emitted by `sanitize_pasted_html` and proves:
/// 1. Every emitted tag name is strictly in the safe allowlist.
/// 2. No dangerous tag (`script`, `iframe`, `svg`, `object`, `embed`, `style`, etc.) ever appears.
/// 3. No `on*` event handler attribute ever appears on any tag.
/// 4. Only `<a>` may carry an attribute, and that attribute may ONLY be `href="..."` whose
///    decoded value passes `is_safe_href` and never uses `javascript:`, `vbscript:`, or `data:`.
fn assert_sanitized_html_is_xss_free(raw_input: &str, sanitized: &str) {
    use editing_forms::is_safe_href;

    const ALLOWED_TAGS: &[&str] = &[
        "b", "i", "u", "em", "strong", "code", "p", "br", "ul", "ol", "li", "a",
    ];
    const FORBIDDEN_TAGS: &[&str] = &[
        "script", "iframe", "object", "embed", "applet", "svg", "math", "style", "template",
        "noscript", "head", "title", "meta", "link", "base", "img", "video", "audio", "form",
        "input",
    ];

    let bytes = sanitized.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let close = sanitized[i + 1..]
            .find('>')
            .map(|r| i + 1 + r)
            .unwrap_or_else(|| {
                panic!(
                    "Unclosed '<' in sanitized HTML for input {:?}: {:?}",
                    raw_input, sanitized
                )
            });
        let inner = &sanitized[i + 1..close];
        assert!(
            !inner.contains('<'),
            "Nested '<' inside emitted tag for input {:?}: {:?}",
            raw_input,
            sanitized
        );

        let trimmed = inner.trim();
        let is_closing = trimmed.starts_with('/');
        let rest = if is_closing { &trimmed[1..] } else { trimmed };
        let name_end = rest
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(rest.len());
        let tag_name = rest[..name_end].to_ascii_lowercase();
        let attr_part = rest[name_end..].trim();

        assert!(
            !FORBIDDEN_TAGS.contains(&tag_name.as_str()),
            "Forbidden tag <{}> escaped sanitizer for input {:?}: {:?}",
            tag_name,
            raw_input,
            sanitized
        );
        assert!(
            ALLOWED_TAGS.contains(&tag_name.as_str()),
            "Non-allowlisted tag <{}> escaped sanitizer for input {:?}: {:?}",
            tag_name,
            raw_input,
            sanitized
        );

        let attr_lower = attr_part.to_ascii_lowercase();
        assert!(
            !attr_lower.contains("onerror")
                && !attr_lower.contains("onload")
                && !attr_lower.contains("onclick")
                && !attr_lower.contains("onmouseover")
                && !attr_lower.contains("onfocus")
                && !attr_lower.contains("javascript:")
                && !attr_lower.contains("vbscript:")
                && !attr_lower.contains("data:"),
            "Dangerous attribute/scheme escaped sanitizer in <{}> for input {:?}: {:?}",
            inner,
            raw_input,
            sanitized
        );

        if is_closing {
            assert!(
                attr_part.is_empty(),
                "Closing tag must have no attributes: </{}>",
                rest
            );
        } else if tag_name != "a" {
            assert!(
                attr_part.is_empty(),
                "Non-anchor tag <{}> must never emit attributes: {:?}",
                tag_name,
                attr_part
            );
        } else if !attr_part.is_empty() {
            let href_val = attr_part
                .strip_prefix("href=\"")
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or_else(|| {
                    panic!(
                        "Anchor tag emitted unexpected attribute {:?} for input {:?}",
                        attr_part, raw_input
                    )
                });
            assert!(
                is_safe_href(href_val),
                "Unsafe href {:?} escaped sanitizer for input {:?}",
                href_val,
                raw_input
            );
        }

        i = close + 1;
    }
}

#[test]
fn proof_html_sanitizer_adversarial_xss_corpus_zero_execution() {
    use editing_forms::sanitize_pasted_html;

    let adversarial_corpus = [
        "<script>alert(1)</script>",
        "<SCRIPT SRC=\"https://evil.example/xss.js\"></SCRIPT>",
        "<scr<script>ipt>alert(1)</scr</script>ipt>",
        "<sc<script>ript>document.cookie</script>",
        "<b onclick=\"alert(1)\" onmouseover='steal()'>safe</b>",
        "<img src=x onerror=alert(1)>",
        "<p ONLOAD=alert(1) onfocus=\"evil()\">hello</p>",
        "<a href=\"JaVaScRiPt:alert(1)\">click</a>",
        "<a href=\"  java&#x09;script:alert(1)\">tab</a>",
        "<a href=\"&#106;&#97;vascript:alert(1)\">dec</a>",
        "<a href=\"&#x6a;avascript:alert(1)\">hex</a>",
        "<a href=\"vbscript:msgbox(1)\">vbs</a>",
        "<a href=\"VbScRiPt:execute(1)\">vbs2</a>",
        "<a href=\"data:text/html,<script>alert(1)</script>\">data</a>",
        "<a href=\"DATA:text/html;base64,PHNjcmlwdD5hbGVydCgxKTwvc2NyaXB0Pg==\">b64</a>",
        "<iframe src=\"https://evil.example\">fallback</iframe>",
        "<IFRAME srcdoc=\"<script>alert(1)</script>\"></IFRAME>",
        "<svg onload=\"alert(1)\"><script>alert(2)</script></svg>",
        "<svg/onload=alert(1)>",
        "<object data=\"javascript:alert(1)\">obj</object>",
        "<embed src=\"data:text/html,<script>alert(1)</script>\">",
        "<style>body { background: url('javascript:alert(1)'); }</style>",
        "<math><mtext></mtext><script>alert(1)</script></math>",
        "<template><script>alert(1)</script></template>",
        "<!-- --><script>alert(1)</script><!-- -->",
        "<a href=\"https://good.example/ok\" onclick=\"evil()\" onmouseover=x>link</a>",
        "<b style=\"expression(alert(1))\">bold</b>",
        "<script><script>nested()</script></script>after",
    ];

    for payload in adversarial_corpus {
        let out = sanitize_pasted_html(payload);
        assert_sanitized_html_is_xss_free(payload, &out);
    }

    // Verify safe formatting and safe HTTPS link survive intact (without event handlers).
    let cleaned_link = sanitize_pasted_html(
        "<a href=\"https://good.example/ok\" onclick=\"evil()\">link</a>",
    );
    assert_eq!(cleaned_link, "<a href=\"https://good.example/ok\">link</a>");

    // Verify nested `<scr<script>ipt>` never reassembles a `<script>` tag.
    let nested = sanitize_pasted_html("<scr<script>ipt>alert(1)</scr</script>ipt>");
    assert!(!nested.to_ascii_lowercase().contains("<script"));
}

#[test]
fn proof_html_sanitizer_randomized_mutation_and_idempotence() {
    use editing_forms::sanitize_pasted_html;

    let mut rng = Rng::new(0x47B1_5A41_712E_0002);
    let fragments = [
        "<script>",
        "</script>",
        "<scr<script>ipt>",
        "<iframe src=x>",
        "</iframe>",
        "<svg onload=alert(1)>",
        "</svg>",
        "<img src=x onerror=alert(1)>",
        "<a href=\"JaVaScRiPt:alert(1)\">",
        "<a href=\"vbscript:evil()\">",
        "<a href=\"data:text/html,<b>hi</b>\">",
        "<a href=\"https://safe.example/doc\" onclick=bad()>",
        "</a>",
        "<b onmouseover=\"x()\">",
        "</b>",
        "<i>",
        "</i>",
        "<code>",
        "</code>",
        "<p>",
        "</p>",
        "<br>",
        "<!-- comment -->",
        "plain text",
        "&lt;script&gt;",
        "<style>x</style>",
    ];

    for _ in 0..1_000 {
        let count = rng.range_usize(1, 10);
        let mut raw = String::new();
        for _ in 0..count {
            raw.push_str(fragments[rng.range_usize(0, fragments.len() - 1)]);
        }

        let once = sanitize_pasted_html(&raw);
        assert_sanitized_html_is_xss_free(&raw, &once);

        // Sanitizer idempotence: sanitizing an already-sanitized output is a fixed point.
        let twice = sanitize_pasted_html(&once);
        assert_eq!(
            once, twice,
            "sanitize_pasted_html is not idempotent on input {:?}",
            raw
        );
    }
}

#[test]
fn proof_html_sanitizer_is_safe_href_and_editable_paste_invariants() {
    use editing_forms::{is_safe_href, EditableDocument};

    let forbidden_urls = [
        "",
        "   ",
        "javascript:alert(1)",
        "JAVASCRIPT:alert(1)",
        "JaVaScRiPt:alert(1)",
        "  java\tscript:alert(1)",
        "java\nscript:alert(1)",
        "\x01javascript:alert(1)",
        "&#106;avascript:alert(1)",
        "&#x6A;avascript:alert(1)",
        "vbscript:msgbox(1)",
        "VBSCRIPT:run()",
        "data:text/html,<script>alert(1)</script>",
        "DATA:text/html;base64,PHNjcmlwdD4=",
        "file:///etc/passwd",
        "blob:https://example.com/uuid",
        "//evil.example/protocol-relative",
    ];
    for url in forbidden_urls {
        assert!(
            !is_safe_href(url),
            "is_safe_href must reject dangerous URL: {:?}",
            url
        );
    }

    let safe_urls = [
        "https://example.com/path?q=1#frag",
        "HTTPS://EXAMPLE.COM/",
        "http://localhost:8080/test",
        "mailto:security@example.com",
        "#section-2",
        "/docs/guide.html",
        "relative/page.html",
    ];
    for url in safe_urls {
        assert!(
            is_safe_href(url),
            "is_safe_href must allow safe URL: {:?}",
            url
        );
    }

    // EditableDocument::paste_html must never inject script body or dangerous tags.
    let mut doc = EditableDocument::new();
    let sanitized = doc.paste_html(
        "<p>Hi <b>world</b><script>exfiltrate()</script><svg onload=x>bad</svg></p>",
    );
    assert_sanitized_html_is_xss_free("paste_html", &sanitized);
    assert!(!doc.text().contains("exfiltrate"));
    assert!(!doc.to_html().to_ascii_lowercase().contains("<script"));
    assert!(!doc.to_html().to_ascii_lowercase().contains("onload"));
}

// ============================================================================
// Proof Group 3: Web Security Policy (`crates/sex-http/src/web_security_policy.rs`)
// ============================================================================

#[test]
fn proof_cors_wildcard_with_credentials_unconditional_refusal() {
    use web_security_policy::{
        CorsCredentialsMode, CorsDecision, CorsPolicy, CorsRejectionReason, CorsRequest, Origin,
        ParsedUrl,
    };

    let methods = ["GET", "HEAD", "POST", "PUT", "DELETE", "PATCH"];
    let allow_creds_variants = [false, true];
    let origins = [
        "https://app.example.com",
        "https://sub.domain.org:8443",
        "http://localhost:3000",
        "null",
    ];
    let target = ParsedUrl::parse("https://api.backend.example/v1/secrets").unwrap();

    // 1. Exhaustive matrix: ACAO: * + credentials == Include MUST ALWAYS be rejected
    //    with WildcardOriginWithCredentials, regardless of ACAC, method, or preflight/actual.
    for &origin_str in &origins {
        let origin = Origin::parse(origin_str).unwrap();
        for &method in &methods {
            for &allow_creds in &allow_creds_variants {
                let mut hdrs = vec![
                    ("Access-Control-Allow-Origin", "*"),
                    ("Access-Control-Allow-Methods", "*"),
                    ("Access-Control-Allow-Headers", "*"),
                ];
                if allow_creds {
                    hdrs.push(("Access-Control-Allow-Credentials", "true"));
                }
                let policy = CorsPolicy::from_headers(&hdrs);
                let req = CorsRequest {
                    origin: origin.clone(),
                    target_url: target.clone(),
                    method: method.to_string(),
                    headers: vec![("X-Custom".to_string(), "1".to_string())],
                    credentials: CorsCredentialsMode::Include,
                };

                assert_eq!(
                    policy.evaluate_actual(&req),
                    CorsDecision::Rejected(CorsRejectionReason::WildcardOriginWithCredentials),
                    "evaluate_actual must unconditionally reject ACAO:* + credentials:include"
                );
                assert_eq!(
                    policy.evaluate_preflight(&req),
                    CorsDecision::Rejected(CorsRejectionReason::WildcardOriginWithCredentials),
                    "evaluate_preflight must unconditionally reject ACAO:* + credentials:include"
                );
            }
        }
    }

    // 2. Exact origin + credentials == Include without ACAC:true -> CredentialsNotAllowed.
    let exact_no_creds =
        CorsPolicy::from_headers(&[("Access-Control-Allow-Origin", "https://app.example.com")]);
    let req_inc = CorsRequest {
        origin: Origin::parse("https://app.example.com").unwrap(),
        target_url: target.clone(),
        method: "GET".to_string(),
        headers: Vec::new(),
        credentials: CorsCredentialsMode::Include,
    };
    assert_eq!(
        exact_no_creds.evaluate_actual(&req_inc),
        CorsDecision::Rejected(CorsRejectionReason::CredentialsNotAllowed)
    );

    // 3. Exact origin + ACAC:true + credentials == Include: wildcard Allow-Methods/Allow-Headers
    //    MUST NOT act as wildcards under credentialed preflight (Fetch §4.9).
    let exact_with_wildcard_meth = CorsPolicy::from_headers(&[
        ("Access-Control-Allow-Origin", "https://app.example.com"),
        ("Access-Control-Allow-Credentials", "true"),
        ("Access-Control-Allow-Methods", "*"),
        ("Access-Control-Allow-Headers", "*"),
    ]);
    let req_put = CorsRequest {
        origin: Origin::parse("https://app.example.com").unwrap(),
        target_url: target,
        method: "PUT".to_string(),
        headers: vec![("X-Token".to_string(), "abc".to_string())],
        credentials: CorsCredentialsMode::Include,
    };
    assert_eq!(
        exact_with_wildcard_meth.evaluate_preflight(&req_put),
        CorsDecision::Rejected(CorsRejectionReason::MethodNotAllowed("PUT".to_string()))
    );
}

#[test]
fn proof_csp3_none_and_nonce_enforcement() {
    use web_security_policy::{CspCheckContext, CspDirective, CspHashAlgorithm, CspPolicy};

    let doc_url = "https://bank.example/dashboard";

    // 1. `'none'` unconditionally blocks inline, same-origin, cross-origin, nonce, and hash.
    let none_policy = CspPolicy::parse("default-src 'none'");
    let blocked_contexts = [
        CspCheckContext {
            document_url: doc_url,
            resource_url: None,
            nonce: None,
            hashes: &[],
            is_inline: true,
            is_parser_inserted: true,
        },
        CspCheckContext {
            document_url: doc_url,
            resource_url: Some("https://bank.example/app.js"),
            nonce: Some("any-nonce"),
            hashes: &[(CspHashAlgorithm::Sha256, "abc123")],
            is_inline: false,
            is_parser_inserted: true,
        },
        CspCheckContext {
            document_url: doc_url,
            resource_url: Some("https://evil.example/x.js"),
            nonce: None,
            hashes: &[],
            is_inline: false,
            is_parser_inserted: false,
        },
    ];
    for ctx in &blocked_contexts {
        let err = none_policy
            .check(CspDirective::ScriptSrc, ctx)
            .expect_err("default-src 'none' must unconditionally block script");
        assert_eq!(err.violated_directive, "default-src");
        assert_eq!(err.effective_directive, "script-src");
    }

    // 2. Nonce enforcement: matching nonce allowed; wrong/empty/missing nonce rejected even
    //    if `'unsafe-inline'` is also listed (CSP3 §6.7.2).
    let nonce_policy = CspPolicy::parse("script-src 'nonce-rAnd0mN0ncE' 'unsafe-inline'");
    let valid_inline = CspCheckContext {
        document_url: doc_url,
        resource_url: None,
        nonce: Some("rAnd0mN0ncE"),
        hashes: &[],
        is_inline: true,
        is_parser_inserted: true,
    };
    assert!(nonce_policy.check(CspDirective::ScriptSrc, &valid_inline).is_ok());

    for bad_nonce in [None, Some(""), Some("rAnd0mN0ncE "), Some("wrong"), Some("rand0mn0nce")] {
        let bad_ctx = CspCheckContext {
            document_url: doc_url,
            resource_url: None,
            nonce: bad_nonce,
            hashes: &[],
            is_inline: true,
            is_parser_inserted: true,
        };
        assert!(
            nonce_policy.check(CspDirective::ScriptSrc, &bad_ctx).is_err(),
            "CSP3 nonce policy must reject inline script with nonce {:?}",
            bad_nonce
        );
    }

    // 3. `'strict-dynamic'` ignores host allowlists for parser-inserted scripts unless nonce matches.
    let sd_policy =
        CspPolicy::parse("script-src 'nonce-s1' 'strict-dynamic' https://cdn.example");
    let parser_cdn_no_nonce = CspCheckContext {
        document_url: doc_url,
        resource_url: Some("https://cdn.example/lib.js"),
        nonce: None,
        hashes: &[],
        is_inline: false,
        is_parser_inserted: true,
    };
    assert!(sd_policy.check(CspDirective::ScriptSrc, &parser_cdn_no_nonce).is_err());

    let dynamic_child = CspCheckContext {
        document_url: doc_url,
        resource_url: Some("https://cdn.example/lib.js"),
        nonce: None,
        hashes: &[],
        is_inline: false,
        is_parser_inserted: false,
    };
    assert!(sd_policy.check(CspDirective::ScriptSrc, &dynamic_child).is_ok());

    // 4. `frame-ancestors 'none'` blocks every ancestor (even same-origin) and does not fall back.
    let fa_none = CspPolicy::parse("default-src *; frame-ancestors 'none'");
    assert!(fa_none
        .check_frame_ancestors(doc_url, &["https://bank.example/parent"])
        .is_err());
}

#[test]
fn proof_coop_coep_shared_array_buffer_truth_table_completeness() {
    use web_security_policy::{
        can_unlock_shared_array_buffer, check_corp, is_cross_origin_isolated, CoepPolicy,
        CoopPolicy, CorpBlockReason, CorpPolicy, Origin,
    };

    let coops = [
        CoopPolicy::UnsafeNone,
        CoopPolicy::SameOriginAllowPopups,
        CoopPolicy::SameOrigin,
    ];
    let coeps = [
        CoepPolicy::UnsafeNone,
        CoepPolicy::RequireCorp,
        CoepPolicy::Credentialless,
    ];
    let secure_flags = [false, true];

    // 1. Exhaustive 3 x 3 x 2 = 18-state SharedArrayBuffer & crossOriginIsolated truth table.
    let mut unlocked_states = 0usize;
    let mut total_states = 0usize;
    for &coop in &coops {
        for &coep in &coeps {
            let expected_coi = coop == CoopPolicy::SameOrigin
                && matches!(coep, CoepPolicy::RequireCorp | CoepPolicy::Credentialless);
            assert_eq!(
                is_cross_origin_isolated(coop, coep),
                expected_coi,
                "crossOriginIsolated mismatch for ({coop:?}, {coep:?})"
            );

            for &secure in &secure_flags {
                total_states += 1;
                let expected_sab = secure && expected_coi;
                let actual_sab = can_unlock_shared_array_buffer(coop, coep, secure);
                assert_eq!(
                    actual_sab, expected_sab,
                    "SharedArrayBuffer unlock mismatch for ({coop:?}, {coep:?}, secure={secure})"
                );
                if actual_sab {
                    unlocked_states += 1;
                }
            }
        }
    }
    assert_eq!(total_states, 18);
    // Exactly 2 of the 18 states unlock SharedArrayBuffer:
    // (SameOrigin, RequireCorp, true) and (SameOrigin, Credentialless, true).
    assert_eq!(unlocked_states, 2);

    // 2. Exhaustive CORP + COEP:require-corp matrix across same-origin, same-site, and cross-site.
    let embedder = Origin::tuple("https", "app.example.com", None);
    let same_origin = Origin::tuple("https", "app.example.com", Some(443));
    let same_site = Origin::tuple("https", "cdn.example.com", None);
    let cross_site = Origin::tuple("https", "other.test", None);

    assert_eq!(
        check_corp(
            &embedder,
            &cross_site,
            None,
            CoepPolicy::RequireCorp,
            false
        ),
        Err(CorpBlockReason::MissingCorpUnderRequireCorp)
    );
    assert_eq!(
        check_corp(
            &embedder,
            &same_site,
            Some(CorpPolicy::SameOrigin),
            CoepPolicy::UnsafeNone,
            true
        ),
        Err(CorpBlockReason::SameOriginRequired)
    );
    assert_eq!(
        check_corp(
            &embedder,
            &cross_site,
            Some(CorpPolicy::SameSite),
            CoepPolicy::UnsafeNone,
            true
        ),
        Err(CorpBlockReason::SameSiteRequired)
    );
    assert!(check_corp(
        &embedder,
        &same_origin,
        Some(CorpPolicy::SameOrigin),
        CoepPolicy::RequireCorp,
        false
    )
    .is_ok());
    assert!(check_corp(
        &embedder,
        &cross_site,
        Some(CorpPolicy::CrossOrigin),
        CoepPolicy::RequireCorp,
        false
    )
    .is_ok());
}

#[test]
fn proof_chips_partitioned_cookie_samesite_secure_invariants() {
    use web_security_policy::{CookieStoreError, Origin, ParsedUrl, PartitionedCookieJar};

    let mut jar = PartitionedCookieJar::new();
    let https_url = ParsedUrl::parse("https://embed.cdn.test/widget").unwrap();
    let http_url = ParsedUrl::parse("http://embed.cdn.test/widget").unwrap();
    let top_a = Origin::tuple("https", "site-a.example", None);
    let top_b = Origin::tuple("https", "site-b.example", None);

    // SameSite=None without Secure MUST be rejected.
    assert_eq!(
        jar.set_cookie_header("sid=1; SameSite=None", &top_a, &https_url, 100),
        Err(CookieStoreError::SameSiteNoneRequiresSecure)
    );
    // Partitioned without Secure MUST be rejected.
    assert_eq!(
        jar.set_cookie_header("pid=1; Partitioned", &top_a, &https_url, 100),
        Err(CookieStoreError::PartitionedRequiresSecure)
    );
    // Secure cookie over plaintext HTTP MUST be rejected.
    assert_eq!(
        jar.set_cookie_header("sid=1; Secure; SameSite=None", &top_a, &http_url, 100),
        Err(CookieStoreError::SecureRequiresHttpsOrigin)
    );

    // Valid CHIPS partitioned cookie stored under site-a MUST NOT leak to site-b.
    jar.set_cookie_header(
        "__Host-chip=secretA; Path=/; Secure; SameSite=None; Partitioned",
        &top_a,
        &https_url,
        100,
    )
    .expect("valid CHIPS cookie");
    assert_eq!(jar.len(), 1);
    assert!(jar
        .cookies_for_request(&top_a, &https_url, false, true, 101)
        .iter()
        .any(|c| c.name == "__Host-chip" && c.value == "secretA"));
    assert!(
        jar.cookies_for_request(&top_b, &https_url, false, true, 101)
            .is_empty(),
        "CHIPS partitioned cookie leaked across top-level sites"
    );
}

// ============================================================================
// Proof Group 4: TLS 1.3 & SAN (`crates/sex-http/src/tls13_trust_hsts.rs`)
// ============================================================================

#[test]
fn proof_tls13_rfc8446_downgrade_sentinel_unconditional_refusal() {
    use tls13_trust_hsts::{
        AlpnProtocol, CipherSuite, ServerHandshakeMessage, ServerHelloMsg, Tls13Client, Tls13State,
        TlsError, TLS11_DOWNGRADE_SENTINEL, TLS12_DOWNGRADE_SENTINEL, TLS_VERSION_1_3,
    };

    let mut rng = Rng::new(0x7151_3000_D046_4ADE);
    let ciphers = [
        CipherSuite::TlsAes128GcmSha256,
        CipherSuite::TlsAes256GcmSha384,
        CipherSuite::TlsChacha20Poly1305Sha256,
    ];
    let sentinels = [TLS12_DOWNGRADE_SENTINEL, TLS11_DOWNGRADE_SENTINEL];
    let versions = [TLS_VERSION_1_3, 0x0303, 0x0302, 0x0301];

    // 500 randomized ServerHello messages carrying RFC 8446 §4.1.3 downgrade sentinels.
    for i in 0..500usize {
        let mut client_random = [0u8; 32];
        rng.fill_bytes(&mut client_random);
        let mut client = Tls13Client::new(
            "secure.example.com",
            ciphers.to_vec(),
            vec![AlpnProtocol::H2, AlpnProtocol::Http11],
            client_random,
        );
        client.start_handshake(&[0xAA; 32]).unwrap();
        assert_eq!(client.state(), Tls13State::WaitServerHello);

        let mut server_random = [0u8; 32];
        rng.fill_bytes(&mut server_random[..24]);
        server_random[24..32].copy_from_slice(&sentinels[i % 2]);

        let sh = ServerHelloMsg {
            negotiated_version: versions[i % versions.len()],
            random: server_random,
            cipher_suite: ciphers[i % ciphers.len()],
            key_share: vec![0xBB; 32],
        };

        let res = client.process_server_message(ServerHandshakeMessage::ServerHello(sh));
        assert_eq!(
            res,
            Err(TlsError::DowngradeDetected),
            "Downgrade sentinel must be unconditionally refused (trial {i})"
        );
        assert_eq!(
            client.state(),
            Tls13State::Failed,
            "Client must permanently transition to Failed on downgrade detection"
        );

        // Once Failed, even a clean ServerHello must be rejected.
        let mut clean_random = [0x11u8; 32];
        clean_random[0] = i as u8;
        let clean_sh = ServerHelloMsg {
            negotiated_version: TLS_VERSION_1_3,
            random: clean_random,
            cipher_suite: CipherSuite::TlsAes128GcmSha256,
            key_share: vec![0xCC; 32],
        };
        assert!(matches!(
            client.process_server_message(ServerHandshakeMessage::ServerHello(clean_sh)),
            Err(TlsError::UnexpectedMessage {
                expected: Tls13State::Failed,
                ..
            })
        ));
    }
}

#[test]
fn proof_tls13_handshake_out_of_order_rejection_exhaustive() {
    use tls13_trust_hsts::{
        AlpnProtocol, CertInfo, CertificateMsg, CertificateRequestMsg, CertificateVerifyMsg,
        CipherSuite, EncryptedExtensionsMsg, FinishedMsg, HandshakeStep, ServerHandshakeMessage,
        ServerHelloMsg, SignatureScheme, Tls13Client, Tls13State, TlsError, TLS_VERSION_1_3,
    };

    let make_cert = || CertInfo {
        subject: "CN=api.example.com".to_string(),
        issuer: "CN=Root CA".to_string(),
        san_dns_names: vec!["api.example.com".to_string()],
        not_before: 1_000,
        not_after: 9_000,
        is_ca: false,
        path_len_constraint: None,
        key_id: [1u8; 32],
        authority_key_id: [2u8; 32],
        signature_valid: true,
    };

    let make_sh = || {
        ServerHandshakeMessage::ServerHello(ServerHelloMsg {
            negotiated_version: TLS_VERSION_1_3,
            random: [0x22; 32],
            cipher_suite: CipherSuite::TlsAes128GcmSha256,
            key_share: vec![0x33; 32],
        })
    };
    let make_ee = || {
        ServerHandshakeMessage::EncryptedExtensions(EncryptedExtensionsMsg {
            alpn: Some(AlpnProtocol::H2),
            early_data_accepted: false,
        })
    };
    let make_cr = || {
        ServerHandshakeMessage::CertificateRequest(CertificateRequestMsg {
            context: vec![1, 2, 3],
        })
    };
    let make_cert_msg = || {
        ServerHandshakeMessage::Certificate(CertificateMsg {
            chain: vec![make_cert()],
            ocsp_response: None,
            scts: Vec::new(),
        })
    };
    let make_cv = || {
        ServerHandshakeMessage::CertificateVerify(CertificateVerifyMsg {
            scheme: SignatureScheme::Ed25519,
            signature: vec![0x44; 64],
        })
    };
    let make_fin = |mac: [u8; 32]| ServerHandshakeMessage::Finished(FinishedMsg { verify_data: mac });

    let fresh_client_at_stage = |stage: usize| -> Tls13Client {
        let mut c = Tls13Client::new(
            "api.example.com",
            vec![CipherSuite::TlsAes128GcmSha256],
            vec![AlpnProtocol::H2],
            [0x11; 32],
        );
        if stage >= 1 {
            c.start_handshake(&[0x55; 32]).unwrap();
        }
        if stage >= 2 {
            c.process_server_message(make_sh()).unwrap();
        }
        if stage >= 3 {
            c.process_server_message(make_ee()).unwrap();
        }
        if stage >= 4 {
            c.process_server_message(make_cert_msg()).unwrap();
        }
        if stage >= 5 {
            c.process_server_message(make_cv()).unwrap();
        }
        if stage >= 6 {
            let mac = c.compute_server_finished_verify_data().unwrap();
            let step = c.process_server_message(make_fin(mac)).unwrap();
            assert!(matches!(step, HandshakeStep::Connected { .. }));
        }
        c
    };

    // Map each stage (0..=6) to the set of illegal message indices (0=SH,1=EE,2=CR,3=Cert,4=CV,5=Fin).
    let illegal_by_stage: &[(usize, Tls13State, &[usize])] = &[
        (0, Tls13State::Start, &[0, 1, 2, 3, 4, 5]),
        (1, Tls13State::WaitServerHello, &[1, 2, 3, 4, 5]),
        (2, Tls13State::WaitEncryptedExtensions, &[0, 2, 3, 4, 5]),
        (3, Tls13State::WaitCertOrCertReq, &[0, 1, 4, 5]),
        (4, Tls13State::WaitCertVerify, &[0, 1, 2, 3, 5]),
        (5, Tls13State::WaitFinished, &[0, 1, 2, 3, 4]),
        (6, Tls13State::Connected, &[0, 1, 2, 3, 4, 5]),
    ];

    for &(stage, expected_state, illegal_msgs) in illegal_by_stage {
        for &msg_idx in illegal_msgs {
            let mut client = fresh_client_at_stage(stage);
            assert_eq!(client.state(), expected_state);
            let msg = match msg_idx {
                0 => make_sh(),
                1 => make_ee(),
                2 => make_cr(),
                3 => make_cert_msg(),
                4 => make_cv(),
                5 => make_fin([0xAA; 32]),
                _ => unreachable!(),
            };
            let err = client
                .process_server_message(msg)
                .expect_err("Out-of-order TLS 1.3 handshake message must be rejected");
            assert!(
                matches!(err, TlsError::UnexpectedMessage { expected, .. } if expected == expected_state),
                "Stage {stage} msg {msg_idx} produced unexpected error: {err:?}"
            );
            assert_eq!(client.state(), Tls13State::Failed);
        }
    }

    // Exhaustive single-bit flip of server Finished.verify_data (256 bits) MUST fail verification.
    let base_client = fresh_client_at_stage(5);
    let good_mac = base_client.compute_server_finished_verify_data().unwrap();
    for byte_idx in 0..32 {
        for bit in 0..8u8 {
            let mut c = base_client.clone();
            let mut bad_mac = good_mac;
            bad_mac[byte_idx] ^= 1u8 << bit;
            assert_eq!(
                c.process_server_message(make_fin(bad_mac)),
                Err(TlsError::FinishedVerifyFailed)
            );
            assert_eq!(c.state(), Tls13State::Failed);
        }
    }
}

#[test]
fn proof_rfc6125_wildcard_san_boundary_invariants() {
    use tls13_trust_hsts::match_san_dns;

    // 1. Valid single-label leftmost wildcards (case-insensitive + optional trailing dot).
    let valid_pairs = [
        ("*.example.com", "api.example.com"),
        ("*.example.com", "API.EXAMPLE.COM"),
        ("*.EXAMPLE.COM.", "sub.example.com."),
        ("*.sub.example.com", "a.sub.example.com"),
        ("exact.example.com", "EXACT.example.com"),
    ];
    for (pat, host) in valid_pairs {
        assert!(
            match_san_dns(pat, host),
            "RFC 6125 valid pair ({pat:?}, {host:?}) must match"
        );
    }

    // 2. Exhaustive RFC 6125 §6.4.3 forbidden wildcard boundary cases.
    let forbidden_pairs = [
        // Multi-label mismatch
        ("*.example.com", "a.b.example.com"),
        ("*.example.com", "x.y.z.example.com"),
        // Apex mismatch (zero labels before suffix)
        ("*.example.com", "example.com"),
        ("*.example.com", ".example.com"),
        // Bare wildcard & multi-wildcard
        ("*", "example.com"),
        ("*", "localhost"),
        ("*.*", "a.b"),
        ("*.*.example.com", "a.b.example.com"),
        // TLD wildcards (suffix has < 2 labels)
        ("*.com", "example.com"),
        ("*.org", "mozilla.org"),
        // Non-leftmost wildcards
        ("a.*.example.com", "a.b.example.com"),
        ("api.example.*", "api.example.com"),
        // Partial-label wildcards
        ("f*.example.com", "foo.example.com"),
        ("*bar.example.com", "foobar.example.com"),
        ("a*b.example.com", "axb.example.com"),
        // IP literals must never match wildcards
        ("*.0.0.1", "127.0.0.1"),
        ("*.1.1.1", "1.1.1.1"),
        // Malformed / empty
        ("", "example.com"),
        ("*.example.com", ""),
        ("*.example.com", "bad..example.com"),
    ];
    for (pat, host) in forbidden_pairs {
        assert!(
            !match_san_dns(pat, host),
            "RFC 6125 forbidden wildcard pair ({pat:?}, {host:?}) MUST be rejected"
        );
    }

    // 3. 500 randomized subdomain depth trials against `*.example.com`.
    let mut rng = Rng::new(0x6125_5A40_F11D_CA4D);
    let labels = ["a", "api", "v2", "edge-1", "cdn", "x"];
    for _ in 0..500 {
        let extra_labels = rng.range_usize(0, 4);
        let mut host = String::new();
        for i in 0..extra_labels {
            if i > 0 {
                host.push('.');
            }
            host.push_str(labels[rng.range_usize(0, labels.len() - 1)]);
        }
        if extra_labels > 0 {
            host.push('.');
        }
        host.push_str("example.com");

        let expected = extra_labels == 1;
        assert_eq!(
            match_san_dns("*.example.com", &host),
            expected,
            "Wildcard SAN depth invariant violated for host {:?} (extra_labels={})",
            host,
            extra_labels
        );
    }
}

// ============================================================================
// Proof Group 5: PKU Site Isolation (`crates/sex-web/src/oopif_isolation.rs`)
// ============================================================================

#[test]
fn proof_pku_site_isolation_cross_origin_distinct_keys_randomized_lifecycle() {
    use oopif_isolation::{
        pkru_key_perm, FrameId, FrameNavigationPolicy, FrameTree, OriginTuple, SandboxFlags,
        PKRU_DENY_ALL, PKRU_READ_ONLY, PKRU_READ_WRITE, PKU_KEY_MAX, PKU_KEY_MIN,
    };

    let origin_pool: Vec<OriginTuple> = (0..20usize)
        .map(|i| OriginTuple::new("https", &format!("site{i}.example"), 443))
        .collect();

    let mut tree = FrameTree::new("https://site0.example/", origin_pool[0].clone()).unwrap();
    let mut live_frames: Vec<FrameId> = vec![tree.root_id()];
    let mut rng = Rng::new(0x00F1_F150_1A7E_1500);
    let policy = FrameNavigationPolicy::allow_all();

    let verify_all_pku_invariants = |tree: &FrameTree, live: &[FrameId]| {
        assert!(
            tree.isolation_manager().verify_isolation_invariant(),
            "SiteIsolationManager internal invariant failed"
        );
        assert_eq!(tree.frame_count(), live.len());

        // Check pairwise cross-origin distinct PKU key / JS heap / process / PD invariant.
        for (idx_a, &fa) in live.iter().enumerate() {
            let na = tree.frame(fa).expect("live frame must exist");
            let sa = tree
                .site_instance_for_frame(fa)
                .expect("live frame must have SiteInstance");
            assert!(sa.pku_key >= PKU_KEY_MIN && sa.pku_key <= PKU_KEY_MAX);

            // Hardware PKRU register mask audit: own key RW, key 0 RO, every other key DENY_ALL.
            let mask = sa.pkru_mask();
            assert_eq!(pkru_key_perm(mask, 0), PKRU_READ_ONLY);
            assert_eq!(pkru_key_perm(mask, sa.pku_key), PKRU_READ_WRITE);
            for k in PKU_KEY_MIN..=PKU_KEY_MAX {
                if k != sa.pku_key {
                    assert_eq!(pkru_key_perm(mask, k), PKRU_DENY_ALL);
                }
            }

            for &fb in &live[idx_a + 1..] {
                let nb = tree.frame(fb).expect("live frame must exist");
                let sb = tree
                    .site_instance_for_frame(fb)
                    .expect("live frame must have SiteInstance");

                if na.active_origin != nb.active_origin {
                    assert_ne!(
                        sa.pku_key, sb.pku_key,
                        "Cross-origin frames {:?} ({:?}) and {:?} ({:?}) shared PKU key {}",
                        fa, na.active_origin, fb, nb.active_origin, sa.pku_key
                    );
                    assert_ne!(sa.js_heap_id, sb.js_heap_id);
                    assert_ne!(sa.process_id, sb.process_id);
                    assert_ne!(sa.pd_id, sb.pd_id);
                } else {
                    assert_eq!(sa.pku_key, sb.pku_key);
                    assert_eq!(sa.id, sb.id);
                }
            }
        }
    };

    for step in 0..1_500usize {
        let op = rng.range_usize(0, 9);
        match op {
            // Create child iframe (50% of steps)
            0..=4 => {
                let parent = live_frames[rng.range_usize(0, live_frames.len() - 1)];
                let origin = origin_pool[rng.range_usize(0, origin_pool.len() - 1)].clone();
                let sandbox = match rng.range_usize(0, 5) {
                    0 => Some(SandboxFlags::NONE),
                    1 => Some(SandboxFlags::ALLOW_SCRIPTS),
                    2 => Some(SandboxFlags::ALLOW_SAME_ORIGIN),
                    _ => None,
                };
                let url = format!("{}/frame/{step}", origin.serialize());
                if let Ok(child_id) = tree.create_iframe(parent, &url, origin, sandbox, &policy) {
                    live_frames.push(child_id);
                }
            }
            // Navigate existing frame (30% of steps)
            5..=7 => {
                let target = live_frames[rng.range_usize(0, live_frames.len() - 1)];
                let new_origin = origin_pool[rng.range_usize(0, origin_pool.len() - 1)].clone();
                let url = format!("{}/nav/{step}", new_origin.serialize());
                let _ = tree.navigate_frame(target, &url, new_origin, &policy);
            }
            // Destroy non-root subtree (20% of steps)
            _ => {
                if live_frames.len() > 1 {
                    let victim = live_frames[rng.range_usize(1, live_frames.len() - 1)];
                    if tree.remove_frame(victim).is_ok() {
                        live_frames.retain(|&id| tree.frame(id).is_some());
                    }
                }
            }
        }

        verify_all_pku_invariants(&tree, &live_frames);
    }
}

#[test]
fn proof_postmessage_exact_origin_mismatch_zero_delivery() {
    use oopif_isolation::{
        FrameNavigationPolicy, FrameTree, Origin, OriginTuple, PostMessageEnvelope,
        PostMessageError, SandboxFlags, TargetOrigin, Transferable,
    };

    let bank = OriginTuple::new("https", "bank.example", 443);
    let evil = OriginTuple::new("https", "evil.example", 443);
    let bank_http = OriginTuple::new("http", "bank.example", 80);
    let bank_port = OriginTuple::new("https", "bank.example", 8443);
    let policy = FrameNavigationPolicy::allow_all();

    let mut tree = FrameTree::new("https://bank.example/app", bank.clone()).unwrap();
    let root = tree.root_id();

    let child = tree
        .create_iframe(root, "https://bank.example/widget", bank.clone(), None, &policy)
        .unwrap();
    let opaque_child = tree
        .create_iframe(
            root,
            "https://bank.example/sandboxed",
            bank.clone(),
            Some(SandboxFlags::ALLOW_SCRIPTS), // no ALLOW_SAME_ORIGIN -> opaque origin
            &policy,
        )
        .unwrap();

    // 1. Mismatched scheme/host/port exact targetOrigin -> zero delivery.
    for wrong_target in [evil.clone(), bank_http.clone(), bank_port.clone()] {
        let before_stats = tree.post_message_stats();
        let res = tree.post_message(PostMessageEnvelope {
            source_frame: root,
            target_frame: child,
            target_origin: TargetOrigin::Exact(wrong_target.clone()),
            payload: b"oauth-secret-token".to_vec(),
            transfers: vec![Transferable::ArrayBuffer {
                buffer_id: 77,
                byte_len: 1024,
                owner_pku_key: 1,
            }],
        });
        assert!(matches!(
            res,
            Err(PostMessageError::OriginMismatch { ref expected, .. }) if *expected == wrong_target
        ));
        assert!(tree.peek_inbox(child).unwrap().is_empty());
        assert_eq!(tree.post_message_stats().delivered, before_stats.delivered);
        assert_eq!(
            tree.post_message_stats().dropped_origin_mismatch,
            before_stats.dropped_origin_mismatch + 1
        );
    }

    // 2. Post-navigation TOCTOU: child navigates from bank.example -> evil.example.
    //    Sender targeting Exact(bank.example) MUST get OriginMismatch with zero delivery.
    tree.navigate_frame(child, "https://evil.example/phish", evil.clone(), &policy)
        .unwrap();
    let res = tree.post_message(PostMessageEnvelope {
        source_frame: root,
        target_frame: child,
        target_origin: TargetOrigin::Exact(bank.clone()),
        payload: b"session-cookie-secret".to_vec(),
        transfers: Vec::new(),
    });
    assert_eq!(
        res,
        Err(PostMessageError::OriginMismatch {
            expected: bank.clone(),
            actual: Origin::Tuple(evil.clone()),
        })
    );
    assert!(tree.peek_inbox(child).unwrap().is_empty());

    // 3. Opaque sandboxed iframe NEVER matches TargetOrigin::Exact(bank.example).
    let res_opaque = tree.post_message(PostMessageEnvelope {
        source_frame: root,
        target_frame: opaque_child,
        target_origin: TargetOrigin::Exact(bank.clone()),
        payload: b"secret-for-bank".to_vec(),
        transfers: Vec::new(),
    });
    assert!(matches!(
        res_opaque,
        Err(PostMessageError::OriginMismatch {
            actual: Origin::Opaque(_),
            ..
        })
    ));
    assert!(tree.peek_inbox(opaque_child).unwrap().is_empty());

    // 4. Matching Exact(evil.example) delivers with authoritative source_origin and PKU re-tag.
    let child_pku = tree.site_instance_for_frame(child).unwrap().pku_key;
    let root_pku = tree.site_instance_for_frame(root).unwrap().pku_key;
    assert_ne!(child_pku, root_pku);

    tree.post_message(PostMessageEnvelope {
        source_frame: root,
        target_frame: child,
        target_origin: TargetOrigin::Exact(evil),
        payload: b"public-ping".to_vec(),
        transfers: vec![Transferable::ArrayBuffer {
            buffer_id: 99,
            byte_len: 64,
            owner_pku_key: root_pku,
        }],
    })
    .expect("exact origin match must deliver");

    let delivered = tree.drain_inbox(child);
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].source_origin, Origin::Tuple(bank));
    assert_eq!(
        delivered[0].transfers,
        vec![Transferable::ArrayBuffer {
            buffer_id: 99,
            byte_len: 64,
            owner_pku_key: child_pku,
        }]
    );
}

#[test]
fn proof_oopif_pku_exhaustion_refuses_cross_origin_aliasing() {
    use oopif_isolation::{
        FrameError, FrameNavigationPolicy, FrameTree, OriginTuple, SiteIsolationError,
        MAX_PKU_DOMAINS,
    };

    let policy = FrameNavigationPolicy::allow_all();
    let root_origin = OriginTuple::new("https", "origin0.example", 443);
    let mut tree = FrameTree::new("https://origin0.example/", root_origin.clone()).unwrap();
    let root = tree.root_id();

    // Fill remaining 14 PKU keys (total = 15 = MAX_PKU_DOMAINS).
    let mut children = Vec::new();
    for i in 1..MAX_PKU_DOMAINS {
        let origin = OriginTuple::new("https", &format!("origin{i}.example"), 443);
        let cid = tree
            .create_iframe(root, &format!("https://origin{i}.example/"), origin, None, &policy)
            .expect("should allocate distinct PKU key");
        children.push(cid);
    }
    assert_eq!(tree.isolation_manager().free_pku_key_count(), 0);
    assert_eq!(tree.isolation_manager().active_instance_count(), MAX_PKU_DOMAINS);

    // 16th distinct origin MUST be refused with PkuKeysExhausted — never aliased!
    let overflow_origin = OriginTuple::new("https", "origin16.example", 443);
    assert_eq!(
        tree.create_iframe(
            root,
            "https://origin16.example/",
            overflow_origin.clone(),
            None,
            &policy,
        ),
        Err(FrameError::Isolation(SiteIsolationError::PkuKeysExhausted))
    );
    assert!(tree.isolation_manager().verify_isolation_invariant());

    // A same-origin iframe still succeeds (shares origin0's SiteInstance without new PKU key).
    let same_origin_child = tree
        .create_iframe(root, "https://origin0.example/sub", root_origin, None, &policy)
        .expect("same-origin iframe reuses existing SiteInstance");
    // Navigating that shared-SiteInstance child to origin16 MUST fail (origin0 still occupied by root).
    assert_eq!(
        tree.navigate_frame(
            same_origin_child,
            "https://origin16.example/",
            overflow_origin.clone(),
            &policy,
        ),
        Err(FrameError::Isolation(SiteIsolationError::PkuKeysExhausted))
    );

    // Removing one cross-origin child frees its PKU key so origin16 can now allocate cleanly.
    tree.remove_frame(children[0]).unwrap();
    assert_eq!(tree.isolation_manager().free_pku_key_count(), 1);
    let reclaimed = tree
        .create_iframe(root, "https://origin16.example/", overflow_origin, None, &policy)
        .expect("freed PKU key must be reusable");
    assert!(tree.site_instance_for_frame(reclaimed).is_some());
    assert!(tree.isolation_manager().verify_isolation_invariant());
}
