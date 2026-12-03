// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_font::shared_pool::{
    family_hash, fnv1a_64, fnv1a_64_update, pack_pool, required_pool_size, FontSpec, PoolError,
    SharedFontPool, ENTRY_SIZE, HEADER_SIZE, MAGIC, VERSION,
};
use sex_font::{FontPoolClient, ResolveSource, Weight};
use sex_web::mse_buffer::QualityRung;
use sex_web::page_pipeline::{
    select_yt_format_for_rung, DocumentOutcome, PagePipeline, RequestAction,
};

const MAX_INPUT_LEN: usize = 4096;

const ALL_RUNGS: [QualityRung; 6] = [
    QualityRung::P360,
    QualityRung::P480,
    QualityRung::P720,
    QualityRung::P1080,
    QualityRung::P1440,
    QualityRung::P2160,
];

const ALL_WEIGHTS: [Weight; 4] = [
    Weight::Regular,
    Weight::Medium,
    Weight::SemiBold,
    Weight::Bold,
];

fn read_u16_le(data: &[u8], offset: usize) -> u16 {
    let b0 = data.get(offset).copied().unwrap_or(0);
    let b1 = data.get(offset + 1).copied().unwrap_or(0);
    u16::from_le_bytes([b0, b1])
}

fn read_u64_le(data: &[u8], offset: usize) -> u64 {
    let mut buf = [0u8; 8];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(offset + i).copied().unwrap_or(0);
    }
    u64::from_le_bytes(buf)
}

fn pick_url(selector: u8, fragment: &str) -> String {
    let clean: String = fragment
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .take(96)
        .collect();
    match selector % 8 {
        0 => format!("https://www.google-analytics.com/g/collect?v=2&id={clean}"),
        1 => format!("https://pubads.g.doubleclick.net/gampad/ads?q={clean}"),
        2 => format!("https://youtu.be/{clean}?si=track123&utm_source=share"),
        3 => format!("https://www.youtube.com/watch?v={clean}&pp=ygU&utm_medium=web"),
        4 => format!("https://example.com/{clean}"),
        5 => format!("https://blog.example.org/post/{clean}"),
        6 => format!("http://localhost:8080/{clean}"),
        _ => fragment.chars().take(128).collect(),
    }
}

fn pick_cache_control(selector: u8, raw: &str) -> Option<String> {
    match selector % 6 {
        0 => None,
        1 => Some(String::from("public, max-age=10")),
        2 => Some(String::from("private, no-store")),
        3 => Some(String::from("no-cache, max-age=0")),
        4 => Some(String::from("max-age=60")),
        _ => Some(raw.chars().take(64).collect()),
    }
}

fn fuzz_page_pipeline(data: &[u8]) {
    let budget = ((read_u16_le(data, 0) as usize) % 32_768).saturating_add(128);
    let mut pipe = PagePipeline::new(budget);
    let default_max_age = (read_u16_le(data, 2) as u64).saturating_add(1);
    pipe.set_default_max_age_ms(default_max_age);

    let text = String::from_utf8_lossy(data);
    let mut now_ms: u64 = read_u64_le(data, 4) % 100_000;
    let fallback_urls = [
        "https://example.com/index.html",
        "https://youtu.be/kaleid04k99?si=fuzz",
        "https://www.google-analytics.com/collect",
    ];

    let steps = (data.len() / 8).clamp(1, 24);
    for i in 0..steps {
        let base = (i * 8) % data.len();
        let op = data[base] % 7;
        let sel = data.get(base + 1).copied().unwrap_or(0);
        let dt = data.get(base + 2).copied().unwrap_or(1) as u64 * 1_000;
        now_ms = now_ms.saturating_add(dt);

        let frag_start = base.min(text.len());
        let mut s = frag_start;
        while s < text.len() && !text.is_char_boundary(s) {
            s += 1;
        }
        let frag = &text[s..];
        let resource_url = pick_url(sel, frag);
        let page_url = if sel & 1 == 0 {
            Some(fallback_urls[(sel as usize) % fallback_urls.len()])
        } else {
            None
        };

        match op {
            0 => {
                // before_request invariants
                let before = pipe.stats();
                let action = pipe.before_request(page_url, &resource_url, now_ms);
                let after = pipe.stats();
                assert_eq!(after.requests_seen, before.requests_seen + 1);
                match &action {
                    RequestAction::Block => {
                        assert!(action.is_blocked());
                        assert!(!action.is_cache_hit());
                        assert!(action.effective_url().is_none());
                        assert!(action.compat().is_none());
                        assert!(!action.qupid_handoff_ready());
                        assert_eq!(after.blocked, before.blocked + 1);
                    }
                    RequestAction::CacheHit { url, .. } => {
                        assert!(!action.is_blocked());
                        assert!(action.is_cache_hit());
                        assert_eq!(action.effective_url(), Some(url.as_str()));
                        assert_eq!(after.cache_hits, before.cache_hits + 1);
                    }
                    RequestAction::Revalidate { url, .. } => {
                        assert!(!action.is_blocked());
                        assert!(!action.is_cache_hit());
                        assert_eq!(action.effective_url(), Some(url.as_str()));
                        assert_eq!(after.cache_revalidations, before.cache_revalidations + 1);
                    }
                    RequestAction::Fetch { url, .. } => {
                        assert!(!action.is_blocked());
                        assert!(!action.is_cache_hit());
                        assert_eq!(action.effective_url(), Some(url.as_str()));
                        assert_eq!(after.network_fetches, before.network_fetches + 1);
                    }
                }
            }
            1 => {
                // record_response invariants
                let cc = pick_cache_control(sel, frag);
                let etag = if sel & 2 == 0 {
                    Some(format!("\"e-{sel}-{i}\""))
                } else {
                    None
                };
                let body_len = (data.get(base + 3).copied().unwrap_or(16) as usize).min(data.len());
                let body = data[..body_len].to_vec();
                let stored = pipe.record_response(
                    &resource_url,
                    "text/html",
                    body,
                    cc.as_deref(),
                    etag,
                    now_ms,
                );
                if matches!(cc.as_deref(), Some("private, no-store")) {
                    assert!(!stored, "no-store response must never be cached");
                }
            }
            2 => {
                // record_not_modified invariants
                let cc = pick_cache_control(sel, frag);
                let _ = pipe.record_not_modified(&resource_url, cc.as_deref(), now_ms);
            }
            3 => {
                // process_document on raw / wrapped HTML
                let prefer_reader = (sel & 1) != 0;
                let html = match sel % 3 {
                    0 => frag.to_string(),
                    1 => format!(
                        "<!doctype html><html><head><title>Fuzz</title></head><body><script>var ytInitialPlayerResponse = {frag};</script></body></html>"
                    ),
                    _ => format!(
                        "<!doctype html><html><head><title>Doc</title></head><body><article><h1>Heading</h1><p>{frag}</p></article></body></html>"
                    ),
                };
                let before = pipe.stats();
                let outcome = pipe.process_document(&resource_url, &html, prefer_reader);
                let after = pipe.stats();
                assert_eq!(after.documents_processed, before.documents_processed + 1);
                assert_eq!(
                    after.documents_processed,
                    after.native_media_handoffs + after.reader_extractions + after.standard_pages
                );
                match outcome {
                    DocumentOutcome::NativeMedia(info) => {
                        assert_eq!(after.native_media_handoffs, before.native_media_handoffs + 1);
                        for rung in ALL_RUNGS {
                            if let Some(fmt) = select_yt_format_for_rung(&info, rung) {
                                assert!(fmt.is_video());
                                assert!(fmt.height.unwrap_or(0) <= rung.height());
                            }
                        }
                    }
                    DocumentOutcome::Reader(article) => {
                        assert_eq!(after.reader_extractions, before.reader_extractions + 1);
                        let _ = article.word_count;
                    }
                    DocumentOutcome::Standard(page) => {
                        assert_eq!(after.standard_pages, before.standard_pages + 1);
                        assert_eq!(page.node_count(), page.dom.nodes.len());
                    }
                }
            }
            4 => {
                // on_spa_navigation
                let next_path = if sel & 1 == 0 {
                    format!("/watch?v=vid{sel}&si=abc")
                } else {
                    frag.chars().take(96).collect()
                };
                let _ = pipe.on_spa_navigation(&resource_url, &next_path);
            }
            5 => {
                // Mutate blocker site exception and re-check
                let host: String = frag
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
                    .take(48)
                    .collect();
                if !host.is_empty() {
                    pipe.blocker_mut().add_site_exception(&host);
                }
            }
            _ => {
                // Verify reset_stats zeroes all counters cleanly
                pipe.reset_stats();
                let st = pipe.stats();
                assert_eq!(st.requests_seen, 0);
                assert_eq!(st.documents_processed, 0);
            }
        }
    }
}

fn recompute_table_checksum(buf: &mut [u8], entry_count: usize) {
    let dir_end = HEADER_SIZE + entry_count * ENTRY_SIZE;
    if buf.len() >= dir_end && buf.len() >= HEADER_SIZE {
        let csum = fnv1a_64_update(fnv1a_64(&buf[0..24]), &buf[HEADER_SIZE..dir_end]);
        buf[24..32].copy_from_slice(&csum.to_le_bytes());
    }
}

fn fuzz_shared_font_pool(data: &[u8]) {
    // 1. Direct untrusted-byte parsing on raw fuzz input.
    let unverified = SharedFontPool::from_bytes(data);
    let verified = SharedFontPool::from_bytes_verified(data);
    let client_unverified = FontPoolClient::bind_bytes(data);
    let client_verified = FontPoolClient::bind_bytes_verified(data);
    let best_effort = FontPoolClient::try_bind_bytes(Some(data));

    match (unverified, verified) {
        (Err(e1), Err(e2)) => {
            assert_eq!(e1, e2);
            assert_eq!(client_unverified.unwrap_err(), e1);
            assert_eq!(client_verified.unwrap_err(), e1);
            assert!(!best_effort.is_mapped());
            assert_eq!(best_effort.last_bind_error(), Some(e1));
        }
        (Ok(pool), Ok(vpool)) => {
            assert_eq!(pool.header(), vpool.header());
            assert!(pool.total_len() <= data.len());
            assert_eq!(pool.len(), pool.entries().count());
            assert!(pool.verify_all_payloads().is_ok());
            assert!(client_unverified.is_ok());
            assert!(client_verified.is_ok());
            assert!(best_effort.is_mapped());
            assert!(best_effort.last_bind_error().is_none());

            let client = client_verified.unwrap();
            let fallback = b"fallback-font-bytes";
            for entry in pool.entries().take(8) {
                let bytes = pool
                    .payload_verified(&entry)
                    .expect("verified pool entry payload must pass");
                let resolved = client.resolve_by_hash(
                    entry.family_hash,
                    entry.weight,
                    entry.italic,
                    fallback,
                );
                assert!(resolved.from_pool());
                assert_eq!(resolved.bytes, bytes);
            }
            let _ = client.resolve("Geist Sans", Weight::Regular, false, fallback);
            let _ = client.resolve_verified("Geist Sans", Weight::Regular, false, fallback);
            let _ = client.resolve_best("Geist Sans", Weight::SemiBold, false, fallback);
            let _ = client.resolve_font("Geist Sans", Weight::Regular, false, fallback);
            assert!(client.stats().total_lookups() >= 4);
        }
        (Ok(pool), Err(PoolError::PayloadChecksumMismatch)) => {
            // Valid header + directory checksum, but corrupted payload hash.
            assert!(client_unverified.is_ok());
            assert_eq!(
                client_verified.unwrap_err(),
                PoolError::PayloadChecksumMismatch
            );
            assert!(best_effort.is_mapped());
            assert_eq!(
                pool.verify_all_payloads().unwrap_err(),
                PoolError::PayloadChecksumMismatch
            );
        }
        (Ok(_), Err(other)) => {
            panic!("from_bytes succeeded but from_bytes_verified returned unexpected error: {other:?}");
        }
        (Err(e), Ok(_)) => {
            panic!("from_bytes failed with {e:?} but from_bytes_verified succeeded");
        }
    }

    // 2. Synthesize a valid SXFP v1 pool from fuzz bytes, then exercise FontPoolClient
    //    and verify strict tamper rejection on every header/directory/payload mutation.
    let split1 = data.len() / 3;
    let split2 = (data.len() * 2) / 3;
    let p0 = &data[..split1];
    let p1 = &data[split1..split2];
    let p2 = &data[split2..];

    let specs = [
        FontSpec::new("Geist Sans", ALL_WEIGHTS[0], false, p0),
        FontSpec::new("Geist Sans", ALL_WEIGHTS[3], false, p1),
        FontSpec::new("Geist Mono", ALL_WEIGHTS[0], true, p2),
    ];

    let needed = required_pool_size(&specs).expect("valid distinct specs must compute size");
    let trailing = (data.first().copied().unwrap_or(0) as usize) % 64;
    let mut packed = vec![0u8; needed + trailing];
    let written = pack_pool(&specs, &mut packed).expect("pack_pool must succeed");
    assert_eq!(written, needed);

    // Valid packed pool must pass full verification and zero-copy FontPoolClient lookup.
    let pool = SharedFontPool::from_bytes_verified(&packed).expect("freshly packed pool is valid");
    assert_eq!(pool.len(), specs.len());
    assert_eq!(pool.header().magic, MAGIC);
    assert_eq!(pool.header().version, VERSION);

    let client = FontPoolClient::bind_bytes_verified(&packed).expect("client bind verified");
    let fallback = b"FALLBACK-SLICE";

    let r0 = client.resolve_verified("geist sans", Weight::Regular, false, fallback);
    assert_eq!(r0.source, ResolveSource::SharedPool);
    assert_eq!(r0.bytes, p0);

    let r_best = client.resolve_best("Geist Sans", Weight::SemiBold, false, fallback);
    assert_eq!(r_best.source, ResolveSource::SharedPoolNearest);
    assert_eq!(r_best.bytes, p1);

    let r_miss = client.resolve("Nonexistent Family", Weight::Regular, false, fallback);
    assert_eq!(r_miss.source, ResolveSource::Fallback);
    assert_eq!(r_miss.bytes, fallback);

    let stats = client.stats();
    assert_eq!(stats.pool_hits, 2);
    assert_eq!(stats.fallback_hits, 1);
    assert_eq!(stats.bytes_saved, (p0.len() + p1.len()) as u64);
    assert!(stats.hit_rate() > 0.0 && stats.hit_rate() <= 1.0);
    client.reset_stats();
    assert_eq!(client.stats().total_lookups(), 0);

    // Tamper 1: Corrupt magic.
    let mut bad_magic = packed.clone();
    bad_magic[0] ^= 0xFF;
    assert_eq!(
        SharedFontPool::from_bytes_verified(&bad_magic).unwrap_err(),
        PoolError::InvalidMagic
    );

    // Tamper 2: Unsupported version.
    let mut bad_ver = packed.clone();
    let bad_v = VERSION.wrapping_add(1);
    bad_ver[4..6].copy_from_slice(&bad_v.to_le_bytes());
    assert_eq!(
        SharedFontPool::from_bytes_verified(&bad_ver).unwrap_err(),
        PoolError::UnsupportedVersion(bad_v)
    );

    // Tamper 3: Non-zero flags / reserved header fields.
    let mut bad_flags = packed.clone();
    bad_flags[6] = 1;
    assert_eq!(
        SharedFontPool::from_bytes_verified(&bad_flags).unwrap_err(),
        PoolError::InvalidReservedField
    );

    // Tamper 4: Corrupt table_checksum.
    let mut bad_csum = packed.clone();
    bad_csum[24] ^= 0x80;
    assert_eq!(
        SharedFontPool::from_bytes_verified(&bad_csum).unwrap_err(),
        PoolError::TableChecksumMismatch
    );

    // Tamper 5: Corrupt directory entry without recomputing table_checksum.
    let mut bad_dir = packed.clone();
    bad_dir[HEADER_SIZE] ^= 0x01;
    assert_eq!(
        SharedFontPool::from_bytes_verified(&bad_dir).unwrap_err(),
        PoolError::TableChecksumMismatch
    );

    // Tamper 6: Valid table_checksum with out-of-bounds payload offset.
    let mut bad_oob = packed.clone();
    let oob_offset = (needed as u32).saturating_add(16);
    bad_oob[HEADER_SIZE + 12..HEADER_SIZE + 16].copy_from_slice(&oob_offset.to_le_bytes());
    recompute_table_checksum(&mut bad_oob, specs.len());
    assert_eq!(
        SharedFontPool::from_bytes_verified(&bad_oob).unwrap_err(),
        PoolError::EntryOutOfBounds
    );

    // Tamper 7: Valid table_checksum with invalid italic flag (> 1).
    let mut bad_italic = packed.clone();
    bad_italic[HEADER_SIZE + 10] = 2;
    recompute_table_checksum(&mut bad_italic, specs.len());
    assert_eq!(
        SharedFontPool::from_bytes_verified(&bad_italic).unwrap_err(),
        PoolError::InvalidItalicFlag
    );

    // Tamper 8: Corrupt payload byte (when p0 is non-empty); verify from_bytes_verified
    // rejects it and FontPoolClient::resolve_verified falls back cleanly.
    if !p0.is_empty() {
        let mut bad_payload = packed.clone();
        let e0 = pool.entry(0).unwrap();
        let off = e0.offset as usize;
        bad_payload[off] ^= 0x5A;
        assert_eq!(
            SharedFontPool::from_bytes_verified(&bad_payload).unwrap_err(),
            PoolError::PayloadChecksumMismatch
        );
        let unv_client =
            FontPoolClient::bind_bytes(&bad_payload).expect("table checksum still valid");
        let resolved = unv_client.resolve_verified("Geist Sans", Weight::Regular, false, fallback);
        assert_eq!(resolved.source, ResolveSource::Fallback);
        assert_eq!(resolved.bytes, fallback);
    }

    // Tamper 9: Truncated buffer below total_len.
    if needed > 1 {
        let truncated = &packed[..needed - 1];
        assert!(SharedFontPool::from_bytes_verified(truncated).is_err());
    }

    // Also test unmapped client invariants and content-hash lookups.
    let unmapped = FontPoolClient::try_bind_bytes(None);
    assert!(!unmapped.is_mapped());
    assert!(unmapped.last_bind_error().is_none());
    let ures = unmapped.resolve("Geist Sans", Weight::Regular, false, fallback);
    assert_eq!(ures.source, ResolveSource::Fallback);
    assert_eq!(pool.get_by_content_hash(fnv1a_64(p0)), Some(p0));
    assert_eq!(pool.get(family_hash("Geist Mono"), 400, true), Some(p2));
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    fuzz_page_pipeline(data);
    fuzz_shared_font_pool(data);
});
