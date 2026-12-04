// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_js::es2024_parser::{Es2024Parser, ParseError, ScopeAnalyzer, SourceType, MAX_PARSE_DEPTH};
use sex_js::es_stdlib::{
    array_filter, array_flat, array_map, array_sort_default, atob, base64_decode, base64_encode,
    btoa, define_property, form_urlencoded_decode, form_urlencoded_encode,
    get_own_property_descriptor, json_parse, json_parse_with_reviver, json_stringify,
    object_assign, object_entries, object_freeze, object_is_frozen, object_is_sealed, object_keys,
    object_seal, percent_decode, percent_encode, str_includes, str_pad_start, str_replace_all,
    str_slice, str_split, str_substring, str_trim, structured_clone, JsDate, JsObject, JsVal,
    PropertyDescriptor, TextDecoder, TextEncoder, Url, UrlSearchParams, MAX_JSON_DEPTH,
};
use sex_js::webcrypto_subtle::{
    aes_gcm_decrypt, aes_gcm_encrypt, base64url_decode, base64url_encode, digest_hash,
    hkdf_derive_bits, hmac, hmac_verify, pbkdf2_derive_bits, AesGcmParams, CryptoError,
    DeriveBitsAlgorithm, GenerateKeyAlgorithm, HashAlgorithm, HkdfParams, ImportKeyAlgorithm,
    JwkKey, KeyData, KeyFormat, KeyUsage, Pbkdf2Params, SubtleCrypto,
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
        let b0 = self.next_u8();
        let b1 = self.next_u8();
        u16::from_le_bytes([b0, b1])
    }

    fn next_i64(&mut self) -> i64 {
        let mut buf = [0u8; 8];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        i64::from_le_bytes(buf)
    }

    fn next_raw_f64(&mut self) -> f64 {
        f64::from_bits(self.next_i64() as u64)
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let want = self.next_u8() as usize;
        let avail = self.data.len().saturating_sub(self.pos);
        let len = want.min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn fuzz_es2024_parser(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let src = String::from_utf8_lossy(&raw[..raw.len().min(2048)]);

    // 1. Parse raw input in both Script and Module modes and run ScopeAnalyzer on valid ASTs.
    if let Ok(program) = Es2024Parser::parse(&src, SourceType::Script) {
        let scope_tree = ScopeAnalyzer::analyze(&program);
        let _ = scope_tree.root();
        let _ = scope_tree.all_captures();
    }
    if let Ok(program) = Es2024Parser::parse_module(&src) {
        let scope_tree = ScopeAnalyzer::analyze(&program);
        let _ = scope_tree.root();
        let _ = scope_tree.all_captures();
    }

    // 2. Adversarial recursion-depth invariant: nesting beyond MAX_PARSE_DEPTH must never
    //    overflow the stack and must fail cleanly with ParseError::MaxDepthExceeded.
    let extra = (c.next_u8() as usize % 32) + 8;
    let depth = MAX_PARSE_DEPTH + extra;
    let kind = c.next_u8() % 4;
    let mut deep = String::with_capacity(depth * 2 + 16);
    match kind {
        0 => {
            for _ in 0..depth {
                deep.push('(');
            }
            deep.push('1');
            for _ in 0..depth {
                deep.push(')');
            }
        }
        1 => {
            for _ in 0..depth {
                deep.push('[');
            }
            deep.push('0');
            for _ in 0..depth {
                deep.push(']');
            }
        }
        2 => {
            for _ in 0..depth {
                deep.push('{');
            }
            for _ in 0..depth {
                deep.push('}');
            }
        }
        _ => {
            for _ in 0..depth {
                deep.push_str("if(1)");
            }
            deep.push_str("x;");
        }
    }
    let res = Es2024Parser::parse_script(&deep);
    assert!(
        matches!(res, Err(ParseError::MaxDepthExceeded { .. })),
        "nesting depth {} > MAX_PARSE_DEPTH ({}) must fail with MaxDepthExceeded, got {:?}",
        depth,
        MAX_PARSE_DEPTH,
        res.is_ok()
    );
}

fn fuzz_es_stdlib(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(1024)]);

    // 1. JSON.parse / JSON.stringify + MAX_JSON_DEPTH guard.
    if let Ok(val) = json_parse(&text) {
        let space = if c.next_bool() { Some("  ") } else { None };
        let _ = json_stringify(&val, space);
        let _ = structured_clone(&val);
    }
    let _ = json_parse_with_reviver(&text, |_k, v| v);

    let json_depth = MAX_JSON_DEPTH + (c.next_u8() as usize % 16) + 4;
    let mut deep_json = String::with_capacity(json_depth * 2 + 2);
    for _ in 0..json_depth {
        deep_json.push('[');
    }
    deep_json.push('1');
    for _ in 0..json_depth {
        deep_json.push(']');
    }
    assert!(
        json_parse(&deep_json).is_err(),
        "JSON nesting beyond MAX_JSON_DEPTH must fail cleanly"
    );

    // 2. WHATWG Url::parse / parse_with_base / UrlSearchParams / percent encoding.
    let url_str = c.next_string(192);
    if let Ok(mut parsed) = Url::parse(&url_str) {
        let _ = parsed.origin();
        let _ = parsed.href();
        let mut params = parsed.search_params();
        params.append("k", "v");
        params.sort();
        parsed.set_search_params(&params);
        let _ = parsed.href();
    }
    if let Ok(base) = Url::parse("https://kaleidoscope.sexos.local:8443/app/index.html?a=1") {
        let _ = Url::parse_with_base(&url_str, &base);
        let _ = Url::parse_with_base(prefix(&text, 192), &base);
    }
    let mut sp = UrlSearchParams::parse(&url_str);
    let qk = c.next_string(16);
    let qv = c.next_string(16);
    let _ = sp.get(&qk);
    let _ = sp.get_all(&qk);
    let _ = sp.has(&qk);
    sp.set(qk.clone(), qv);
    sp.sort();
    let _ = sp.to_query_string();
    sp.delete(&qk);

    let enc = percent_encode(&qk);
    let _ = percent_decode(&enc);
    let _ = percent_decode(&url_str);
    let fenc = form_urlencoded_encode(&qk);
    let _ = form_urlencoded_decode(&fenc);
    let _ = form_urlencoded_decode(&url_str);

    // 3. Base64 encode/decode + btoa/atob roundtrip invariants.
    let b64_bytes = c.next_bytes(96);
    let encoded = base64_encode(b64_bytes);
    let decoded = base64_decode(&encoded);
    assert_eq!(
        decoded.as_deref(),
        Ok(b64_bytes),
        "base64_decode(base64_encode(x)) must roundtrip exactly"
    );
    let b64_fuzz = c.next_string(128);
    let _ = base64_decode(&b64_fuzz);
    let _ = base64_decode(prefix(&text, 128));
    if let Ok(b64_s) = btoa(&b64_fuzz) {
        let _ = atob(&b64_s);
    }
    let _ = atob(&b64_fuzz);

    // 4. JsDate::parse, epoch ms, UTC parts, and ISO-8601 formatting.
    let date_str = c.next_string(64);
    let d1 = JsDate::parse(&date_str);
    let _ = (d1.is_valid(), d1.get_time(), d1.utc_parts(), d1.to_iso_string());
    let d2 = JsDate::parse(prefix(&text, 64));
    let _ = (d2.is_valid(), d2.utc_parts(), d2.to_iso_string());
    let d3 = JsDate::from_epoch_ms(c.next_raw_f64());
    let _ = (d3.is_valid(), d3.utc_parts(), d3.to_iso_string());
    let year = 1970 + i64::from(c.next_u16() % 300);
    let month = u32::from(c.next_u8() % 14);
    let day = u32::from(c.next_u8() % 33);
    let d4 = JsDate::from_utc_parts(year, month, day, 12, 30, 45, 500);
    let _ = d4.to_iso_string();

    // 5. TextEncoder / TextDecoder, Object/Array/String builtins.
    let te = TextEncoder;
    let utf8_bytes = te.encode(&url_str);
    let td_lossy = TextDecoder::new(false, c.next_bool());
    let td_fatal = TextDecoder::new(true, c.next_bool());
    let _ = td_lossy.decode(b64_bytes);
    let _ = td_fatal.decode(b64_bytes);
    let _ = td_fatal.decode(&utf8_bytes);

    let mut obj = JsObject::new();
    let _ = define_property(&mut obj, &qk, PropertyDescriptor::data(JsVal::Str(url_str.clone())));
    let _ = get_own_property_descriptor(&obj, &qk);
    let mut dst = JsObject::new();
    let _ = object_assign(&mut dst, &[&obj]);
    let _ = (object_keys(&dst), object_entries(&dst));
    if c.next_bool() {
        object_freeze(&mut dst);
        assert!(object_is_frozen(&dst));
    } else {
        object_seal(&mut dst);
        assert!(object_is_sealed(&dst));
    }

    let mut arr = vec![
        JsVal::Number(c.next_raw_f64()),
        JsVal::Str(qk.clone()),
        JsVal::Bool(c.next_bool()),
        JsVal::Null,
    ];
    array_sort_default(&mut arr);
    let mapped = array_map(&arr, |v, _| v.clone());
    let filtered = array_filter(&mapped, |v, _| v.is_truthy());
    let _ = array_flat(&filtered, 2);

    let _ = str_slice(&url_str, -8, Some(16));
    let _ = str_substring(&url_str, 0, Some(12));
    let _ = str_split(&url_str, Some("/"), Some(8));
    let _ = str_trim(&url_str);
    let _ = str_pad_start(&qk, 16, "0");
    let _ = str_replace_all(&url_str, "a", "b");
    let _ = str_includes(&url_str, &qk, 0);
}

fn fuzz_webcrypto_subtle(c: &mut ByteCursor<'_>) {
    let mut seed = [0u8; 32];
    for slot in &mut seed {
        *slot = c.next_u8();
    }
    let mut subtle = SubtleCrypto::new(seed);

    let hash_alg = match c.next_u8() % 3 {
        0 => HashAlgorithm::Sha256,
        1 => HashAlgorithm::Sha384,
        _ => HashAlgorithm::Sha512,
    };

    let msg = c.next_bytes(128);
    let aad = c.next_bytes(64);
    let iv_raw = c.next_bytes(24);
    let digest = subtle.digest(hash_alg, msg);
    assert_eq!(digest.len(), hash_alg.output_len());
    let _ = digest_hash(hash_alg, aad);

    // 1. AES-GCM encrypt/decrypt + tamper rejection invariant.
    let key_bits = if c.next_bool() { 256 } else { 128 };
    let tag_bits = match c.next_u8() % 5 {
        0 => 128,
        1 => 120,
        2 => 112,
        3 => 104,
        _ => 96,
    };
    let iv_12 = {
        let mut iv = [0u8; 12];
        for (i, slot) in iv.iter_mut().enumerate() {
            *slot = iv_raw.get(i).copied().unwrap_or(c.next_u8());
        }
        iv
    };

    if let Ok(key) = subtle.generate_key(
        GenerateKeyAlgorithm::AesGcm { length: key_bits },
        true,
        KeyUsage::ENCRYPT | KeyUsage::DECRYPT,
    ) {
        let params = AesGcmParams {
            iv: &iv_12,
            additional_data: aad,
            tag_length: Some(tag_bits),
        };
        let ct = subtle
            .encrypt(&params, &key, msg)
            .expect("valid AES-GCM encrypt must succeed");
        let pt = subtle
            .decrypt(&params, &key, &ct)
            .expect("valid AES-GCM decrypt must succeed");
        assert_eq!(pt.as_slice(), msg, "AES-GCM roundtrip must match plaintext");

        // Flip a bit in ciphertext/tag and assert tamper rejection.
        let mut tampered = ct.clone();
        let flip_idx = (c.next_u8() as usize) % tampered.len();
        let flip_bit = 1u8 << (c.next_u8() % 8);
        tampered[flip_idx] ^= flip_bit;
        let tampered_res = subtle.decrypt(&params, &key, &tampered);
        assert_eq!(
            tampered_res,
            Err(CryptoError::OperationError),
            "AES-GCM must reject bit-flipped ciphertext/tag"
        );

        // Flip AAD and assert tamper rejection.
        let mut tampered_aad = aad.to_vec();
        tampered_aad.push(0xA5);
        let aad_params = AesGcmParams {
            iv: &iv_12,
            additional_data: &tampered_aad,
            tag_length: Some(tag_bits),
        };
        assert_eq!(
            subtle.decrypt(&aad_params, &key, &ct),
            Err(CryptoError::OperationError),
            "AES-GCM must reject modified AAD"
        );

        // JWK export -> import roundtrip.
        if let Ok(KeyData::Jwk(exported_jwk)) = subtle.export_key(KeyFormat::Jwk, &key) {
            let reimported = subtle
                .import_key(
                    KeyData::Jwk(exported_jwk),
                    ImportKeyAlgorithm::AesGcm,
                    false,
                    KeyUsage::DECRYPT,
                )
                .expect("valid exported JWK must re-import");
            assert_eq!(
                subtle.export_key(KeyFormat::Raw, &reimported),
                Err(CryptoError::InvalidAccessError),
                "non-extractable key must refuse export"
            );
            let pt2 = subtle
                .decrypt(&params, &reimported, &ct)
                .expect("re-imported JWK key must decrypt");
            assert_eq!(pt2.as_slice(), msg);
        }
    }

    // Also fuzz raw aes_gcm_encrypt / aes_gcm_decrypt with arbitrary key/IV/tag lengths.
    let raw_key = c.next_bytes(40);
    let raw_tag_bits = usize::from(c.next_u8());
    let _ = aes_gcm_encrypt(raw_key, iv_raw, aad, msg, raw_tag_bits);
    let _ = aes_gcm_decrypt(raw_key, iv_raw, aad, msg, raw_tag_bits);

    // 2. Fuzz JWK import with arbitrary fields across algorithms.
    let jwk_kty = if c.next_bool() {
        String::from("oct")
    } else {
        c.next_string(8)
    };
    let jwk_k = if c.next_bool() {
        base64url_encode(raw_key)
    } else {
        c.next_string(64)
    };
    let jwk_alg = if c.next_bool() {
        Some(c.next_string(12))
    } else {
        None
    };
    let jwk_ops = if c.next_bool() {
        Some(vec![c.next_string(12), c.next_string(12)])
    } else {
        None
    };
    let fuzz_jwk = JwkKey {
        kty: jwk_kty,
        k: jwk_k.clone(),
        alg: jwk_alg,
        ext: Some(c.next_bool()),
        key_ops: jwk_ops,
    };
    let import_alg = match c.next_u8() % 4 {
        0 => ImportKeyAlgorithm::AesGcm,
        1 => ImportKeyAlgorithm::Hmac { hash: hash_alg },
        2 => ImportKeyAlgorithm::Hkdf,
        _ => ImportKeyAlgorithm::Pbkdf2,
    };
    let usages = match c.next_u8() % 4 {
        0 => KeyUsage::ENCRYPT | KeyUsage::DECRYPT,
        1 => KeyUsage::SIGN | KeyUsage::VERIFY,
        2 => KeyUsage::DERIVE_BITS,
        _ => KeyUsage::EMPTY,
    };
    let _ = subtle.import_key(KeyData::Jwk(fuzz_jwk), import_alg, c.next_bool(), usages);
    let _ = base64url_decode(&jwk_k);

    // 3. HMAC, HKDF, PBKDF2 (bounded iterations), and RNG/UUID.
    let mac = hmac(hash_alg, raw_key, msg);
    assert!(hmac_verify(hash_alg, raw_key, msg, &mac));
    let derive_bits = usize::from(c.next_u8() % 8) * 8;
    let _ = hkdf_derive_bits(hash_alg, raw_key, iv_raw, aad, derive_bits);
    let iters = u32::from(c.next_u8() % 8);
    let _ = pbkdf2_derive_bits(hash_alg, raw_key, iv_raw, iters, derive_bits);

    if let Ok(hkdf_key) = subtle.import_key(
        KeyData::Raw(raw_key.to_vec()),
        ImportKeyAlgorithm::Hkdf,
        false,
        KeyUsage::DERIVE_BITS,
    ) {
        let _ = subtle.derive_bits(
            &DeriveBitsAlgorithm::Hkdf(HkdfParams {
                hash: hash_alg,
                salt: iv_raw,
                info: aad,
            }),
            &hkdf_key,
            derive_bits,
        );
    }
    if let Ok(pbkdf2_key) = subtle.import_key(
        KeyData::Raw(raw_key.to_vec()),
        ImportKeyAlgorithm::Pbkdf2,
        false,
        KeyUsage::DERIVE_BITS,
    ) {
        let _ = subtle.derive_bits(
            &DeriveBitsAlgorithm::Pbkdf2(Pbkdf2Params {
                hash: hash_alg,
                salt: iv_raw,
                iterations: iters,
            }),
            &pbkdf2_key,
            derive_bits,
        );
    }

    let mut rand_buf = [0u8; 32];
    let _ = subtle.get_random_values(&mut rand_buf);
    let uuid = subtle.random_uuid();
    assert_eq!(uuid.len(), 36);
}

/// Longest prefix of `s` of at most `max` bytes that ends on a char boundary.
fn prefix(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode & 0x03 {
        0 => fuzz_es2024_parser(&mut cursor, payload),
        1 => fuzz_es_stdlib(&mut cursor, payload),
        2 => fuzz_webcrypto_subtle(&mut cursor),
        _ => {
            fuzz_es2024_parser(&mut cursor, payload);
            fuzz_es_stdlib(&mut cursor, payload);
            fuzz_webcrypto_subtle(&mut cursor);
        }
    }
});
