// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_web::downloads::{
    sanitize_filename, DownloadError, DownloadManager, DownloadState, ExpectedDigest,
    Fnv1a64Hasher, Sha256Hasher,
};
use sex_web::reader_mode::{extract_reader_article, ReaderBlock};

const MAX_HTML_LEN: usize = 8192;
const MAX_TOTAL_BYTES: u64 = 1u64 << 40; // 1 TiB cap to keep ETA arithmetic in realistic range

fn check_reader_article(html: &str) {
    if let Some(article) = extract_reader_article(html) {
        assert!(
            article.word_count >= 30,
            "extracted article must have at least 30 words, got {}",
            article.word_count
        );
        let expected_min = ((article.word_count + 224) / 225).max(1) as u32;
        assert!(
            article.reading_time_min >= 1,
            "reading_time_min must be >= 1"
        );
        assert_eq!(
            article.reading_time_min, expected_min,
            "reading_time_min mismatch for {} words",
            article.word_count
        );
        assert!(
            !article.blocks.is_empty(),
            "extracted article must contain at least one block"
        );

        let mut title_count = 0usize;
        for (idx, block) in article.blocks.iter().enumerate() {
            match block {
                ReaderBlock::Title(t) => {
                    title_count += 1;
                    assert_eq!(idx, 0, "Title block must appear only at index 0");
                    assert_eq!(t, &article.title);
                    assert!(!t.is_empty());
                }
                ReaderBlock::Heading { level, text } => {
                    assert!(
                        (1..=6).contains(level),
                        "heading level out of range: {}",
                        level
                    );
                    assert!(!text.is_empty());
                }
                ReaderBlock::Paragraph(s)
                | ReaderBlock::Quote(s)
                | ReaderBlock::Code(s)
                | ReaderBlock::ListItem(s) => {
                    assert!(!s.is_empty(), "reader block text must be non-empty");
                }
            }
        }
        assert!(title_count <= 1, "at most one Title block may be emitted");
    }
}

fn check_sanitized_filename(raw: &str) {
    let clean = sanitize_filename(raw);
    assert!(!clean.is_empty(), "sanitized filename must not be empty");
    assert!(
        clean.len() <= 180,
        "sanitized filename length {} exceeded 180",
        clean.len()
    );
    assert!(
        !clean.contains('/'),
        "sanitized filename contains '/': {:?}",
        clean
    );
    assert!(
        !clean.contains('\\'),
        "sanitized filename contains '\\\\': {:?}",
        clean
    );
    assert!(
        !clean.contains(".."),
        "sanitized filename contains '..': {:?}",
        clean
    );
    assert!(
        !clean.contains('\0'),
        "sanitized filename contains NUL: {:?}",
        clean
    );
    assert!(
        !clean.chars().any(|c| c.is_control()),
        "sanitized filename contains control char: {:?}",
        clean
    );
}

fn fuzz_downloads(data: &[u8]) {
    if data.is_empty() {
        return;
    }

    // 1. Fuzz sanitize_filename with raw, lossy, and traversal-prefixed inputs.
    let raw_str = String::from_utf8_lossy(&data[..data.len().min(512)]);
    check_sanitized_filename(&raw_str);
    check_sanitized_filename(&format!("../../{raw_str}?token=1#frag"));
    check_sanitized_filename(&format!("..\\..\\{raw_str}\0.bin"));

    // 2. Fuzz DownloadManager lifecycle, Range/206/200, chunking, and SHA-256 / FNV-1a accounting.
    let mut mgr = DownloadManager::new();
    let initial_total = if data[0] & 1 == 0 {
        None
    } else {
        let lo = u64::from(data.get(1).copied().unwrap_or(0));
        let hi = u64::from(data.get(2).copied().unwrap_or(0));
        Some(((hi << 8) | lo).min(MAX_TOTAL_BYTES))
    };

    let expected_digest = match data[0] % 3 {
        0 => None,
        1 => Some(ExpectedDigest::Fnv1a64(u64::from(data[0]))),
        _ => Some(ExpectedDigest::Sha256([data[0]; 32])),
    };

    let mut now_ms: u64 = 1_000;
    let id = mgr.start(
        "https://downloads.sexos.local/artifact.bin",
        &raw_str,
        initial_total,
        expected_digest,
        now_ms,
    );

    if let Some(item) = mgr.get(id) {
        check_sanitized_filename(&item.filename);
        assert_eq!(item.bytes_received, 0);
        assert_eq!(item.resume_offset(), 0);
        assert_eq!(item.resume_header(), None);
    }

    let mut ref_bytes: Vec<u8> = Vec::new();
    let mut cursor = 3usize.min(data.len());
    let mut steps = 0usize;

    while cursor < data.len() && steps < 64 {
        steps += 1;
        let op = data[cursor] % 9;
        cursor += 1;

        let dt = u64::from(data.get(cursor).copied().unwrap_or(0));
        if cursor < data.len() {
            cursor += 1;
        }
        // Exercise monotonic, zero-delta, and occasional backwards clock steps.
        if dt & 0x80 != 0 {
            now_ms = now_ms.saturating_sub(dt & 0x7f);
        } else {
            now_ms = now_ms.saturating_add(dt * 10);
        }

        match op {
            0 | 1 | 2 => {
                // Feed chunk.
                let chunk_len = usize::from(data.get(cursor).copied().unwrap_or(0)) % 96;
                if cursor < data.len() {
                    cursor += 1;
                }
                let end = (cursor + chunk_len).min(data.len());
                let chunk = &data[cursor..end];
                cursor = end;

                let res = mgr.on_chunk(id, chunk, now_ms);
                if res.is_ok() {
                    ref_bytes.extend_from_slice(chunk);
                }
            }
            3 => {
                // Apply server response: 206, 200, or error status.
                let code_sel = data.get(cursor).copied().unwrap_or(0);
                if cursor < data.len() {
                    cursor += 1;
                }
                let status = match code_sel % 4 {
                    0 => 206,
                    1 => 200,
                    2 => 404,
                    _ => 500,
                };
                let content_len = if code_sel & 4 != 0 {
                    Some(u64::from(code_sel) * 16)
                } else {
                    None
                };
                let accepts_ranges = code_sel & 8 != 0;
                let was_nonzero = mgr.get(id).map_or(false, |i| i.bytes_received > 0);
                let res = mgr.apply_server_response(id, status, content_len, accepts_ranges);
                if res.is_ok() && status == 200 && was_nonzero {
                    ref_bytes.clear();
                }
            }
            4 => {
                let _ = mgr.pause(id);
            }
            5 => {
                let res = mgr.resume(id, now_ms);
                if let Ok(header) = res {
                    if let Some(item) = mgr.get(id) {
                        assert_eq!(header, item.resume_header());
                    }
                }
            }
            6 => {
                let _ = mgr.finish(id);
            }
            7 => {
                let accept = data.get(cursor).copied().unwrap_or(0) & 1 == 0;
                let _ = mgr.finish_with_verifier(id, |_fnv, _sha| accept);
            }
            _ => {
                let _ = mgr.fail(id, DownloadError::Network(String::from("fuzz reset")));
            }
        }

        if let Some(item) = mgr.get(id) {
            assert_eq!(
                item.bytes_received,
                ref_bytes.len() as u64,
                "bytes_received accounting diverged from accepted chunks"
            );
            assert_eq!(item.resume_offset(), item.bytes_received);

            let expected_header = if item.bytes_received > 0 && item.state != DownloadState::Completed {
                Some(format!("Range: bytes={}-", item.bytes_received))
            } else {
                None
            };
            assert_eq!(item.resume_header(), expected_header);

            if let Some(pm) = item.progress_permille() {
                assert!(pm <= 1000, "progress_permille {} > 1000", pm);
            }
            let _ = item.eta_seconds();

            // Verify incremental SHA-256 and FNV-1a match one-shot reference hashes.
            let mut ref_sha = Sha256Hasher::new();
            ref_sha.update(&ref_bytes);
            assert_eq!(item.sha256(), ref_sha.finish(), "incremental SHA-256 mismatch");

            let mut ref_fnv = Fnv1a64Hasher::new();
            ref_fnv.update(&ref_bytes);
            assert_eq!(item.fnv1a64(), ref_fnv.finish(), "incremental FNV-1a mismatch");
        }
    }

    let total_counted = mgr.count_by_state(DownloadState::Active)
        + mgr.count_by_state(DownloadState::Paused)
        + mgr.count_by_state(DownloadState::Completed)
        + mgr.count_by_state(DownloadState::Failed);
    assert_eq!(total_counted, mgr.list().len());
    let _ = mgr.remove(id);
    assert!(mgr.list().is_empty());
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }

    let bounded = &data[..data.len().min(MAX_HTML_LEN)];
    let html = String::from_utf8_lossy(bounded);
    check_reader_article(&html);

    // Also probe wrapped article HTML so the scorer and block collector get deep coverage
    // even when raw bytes lack closing tags.
    if bounded.len() <= 2048 {
        let wrapped = format!(
            "<!doctype html><html><head><title>Fuzz</title></head><body><article><h1>Fuzz</h1><p>{}</p></article></body></html>",
            html
        );
        check_reader_article(&wrapped);
    }

    fuzz_downloads(bounded);
});
