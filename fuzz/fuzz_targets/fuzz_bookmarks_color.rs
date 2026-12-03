// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use std::cmp::Ordering;
use std::collections::HashSet;

use libfuzzer_sys::fuzz_target;
use sex_web::bookmarks::{
    compute_frecency, normalize_url_key, recency_weight, BookmarkError, BookmarkStore, FolderId,
    OmniboxIndex, OmniboxSource, ROOT_FOLDER_ID,
};
use splicy::color_grade::{ColorGrade, GradeLut1D, RgbHistogram};

const MAX_INPUT_LEN: usize = 4096;

const SPECIAL_FLOATS: [f32; 12] = [
    0.0,
    -0.0,
    1.0,
    -1.0,
    0.5,
    4.0,
    f32::NAN,
    f32::INFINITY,
    f32::NEG_INFINITY,
    f32::MAX,
    f32::MIN,
    f32::MIN_POSITIVE,
];

fn pick_f32(data: &[u8], offset: usize) -> f32 {
    let tag = data.get(offset).copied().unwrap_or(0);
    if tag & 1 == 0 {
        SPECIAL_FLOATS[((tag >> 1) as usize) % SPECIAL_FLOATS.len()]
    } else {
        let b0 = data.get(offset + 1).copied().unwrap_or(0);
        let b1 = data.get(offset + 2).copied().unwrap_or(0);
        let b2 = data.get(offset + 3).copied().unwrap_or(0);
        let b3 = data.get(offset + 4).copied().unwrap_or(0);
        f32::from_le_bytes([b0, b1, b2, b3])
    }
}

fn read_u64_le(data: &[u8], offset: usize) -> u64 {
    let mut buf = [0u8; 8];
    for (i, slot) in buf.iter_mut().enumerate() {
        *slot = data.get(offset + i).copied().unwrap_or(0);
    }
    u64::from_le_bytes(buf)
}

fn is_ancestor(store: &BookmarkStore, candidate_ancestor: FolderId, node: FolderId) -> bool {
    let mut cur = Some(node);
    let mut steps = 0usize;
    let limit = store.folders().len().saturating_add(1);
    while let Some(id) = cur {
        if id == candidate_ancestor {
            return true;
        }
        steps += 1;
        if steps > limit {
            break;
        }
        cur = store.folder(id).and_then(|f| f.parent_id);
    }
    false
}

fn assert_valid_folder_tree(store: &BookmarkStore) {
    let root = store
        .folder(ROOT_FOLDER_ID)
        .expect("root folder must always exist");
    assert_eq!(root.parent_id, None, "root folder must have no parent");

    let max_hops = store.folders().len();
    let mut seen_ids = HashSet::with_capacity(store.folders().len());
    for folder in store.folders() {
        assert!(
            seen_ids.insert(folder.id),
            "duplicate folder id {}",
            folder.id
        );
        if folder.id != ROOT_FOLDER_ID {
            let mut cur = folder.parent_id;
            let mut hops = 0usize;
            let mut reached_root = false;
            while let Some(pid) = cur {
                hops += 1;
                assert!(
                    hops <= max_hops,
                    "cycle detected in folder hierarchy starting at {}",
                    folder.id
                );
                if pid == ROOT_FOLDER_ID {
                    reached_root = true;
                    break;
                }
                let parent = store
                    .folder(pid)
                    .expect("folder parent_id must reference an existing folder");
                cur = parent.parent_id;
            }
            assert!(
                reached_root,
                "folder {} does not terminate at root",
                folder.id
            );
        }

        let path = store.folder_path(folder.id);
        assert!(!path.is_empty(), "folder_path must be non-empty");
        assert_eq!(path[0], root.name.as_str());
    }

    let mut seen_urls = HashSet::with_capacity(store.len());
    for bm in store.bookmarks() {
        assert!(
            store.folder(bm.folder_id).is_some(),
            "bookmark {} references missing folder {}",
            bm.id,
            bm.folder_id
        );
        assert!(!bm.url.trim().is_empty(), "bookmark url must be non-empty");
        let key = normalize_url_key(&bm.url);
        assert!(
            seen_urls.insert(key),
            "duplicate canonical bookmark URL in store: {}",
            bm.url
        );
    }
}

fn fuzz_raw_bookmark_json(data: &[u8]) {
    let raw = String::from_utf8_lossy(data);
    if let Ok(store) = BookmarkStore::import_json(&raw) {
        let root = store
            .folder(ROOT_FOLDER_ID)
            .expect("imported store must always have root folder");
        assert_eq!(root.parent_id, None);

        // Guard against u64::MAX IDs in untrusted JSON before re-import.
        let has_max_id = store.folders().iter().any(|f| f.id == u64::MAX)
            || store.bookmarks().iter().any(|b| b.id == u64::MAX);
        if !has_max_id {
            let exported = store.export_json();
            let restored = BookmarkStore::import_json(&exported)
                .expect("exported bookmark JSON must re-import cleanly");
            assert_eq!(restored.folders(), store.folders());
            assert_eq!(restored.bookmarks(), store.bookmarks());
            assert_eq!(restored.export_json(), exported);
        }
    }
}

fn fuzz_bookmarks_and_omnibox(data: &[u8]) {
    let mut store = BookmarkStore::new();
    let mut folder_ids: Vec<FolderId> = vec![ROOT_FOLDER_ID];
    let mut bookmark_ids: Vec<u64> = Vec::new();
    let mut now_ms: u64 = 1_000_000;

    // Root folder invariants.
    assert_eq!(
        store.remove_folder(ROOT_FOLDER_ID, true),
        Err(BookmarkError::CannotRemoveRoot)
    );
    assert_eq!(
        store.remove_folder(ROOT_FOLDER_ID, false),
        Err(BookmarkError::CannotRemoveRoot)
    );
    assert_eq!(
        store.move_folder(ROOT_FOLDER_ID, ROOT_FOLDER_ID),
        Err(BookmarkError::CycleDetected)
    );

    let mut cursor = 0usize;
    let mut steps = 0usize;
    while cursor < data.len() && steps < 48 {
        steps += 1;
        let op = data[cursor] % 10;
        cursor += 1;
        let a = data.get(cursor).copied().unwrap_or(0);
        let b = data.get(cursor + 1).copied().unwrap_or(0);
        cursor = (cursor + 2).min(data.len());
        now_ms = now_ms.saturating_add(u64::from(a) * 1_000);

        match op {
            0 | 1 => {
                // Create folder under an existing (or occasionally invalid) parent.
                let parent = if a & 0x80 != 0 {
                    u64::from(b) + 1000
                } else {
                    folder_ids[usize::from(a) % folder_ids.len()]
                };
                let name = match b % 5 {
                    0 => format!("Folder_{}_{}", steps, b),
                    1 => format!("Work \"{}\" \\ Notes\nTab\t", b),
                    2 => "   ".to_string(),
                    3 => format!("Dev/Rust/{}", a),
                    _ => format!("F\u{0007}_{}", b),
                };
                if let Ok(fid) = store.create_folder(parent, &name, now_ms) {
                    folder_ids.push(fid);
                }
            }
            2 | 3 => {
                // Move folder with explicit cycle-rejection oracle.
                let src = folder_ids[usize::from(a) % folder_ids.len()];
                let dst = folder_ids[usize::from(b) % folder_ids.len()];
                let expect_cycle = src == ROOT_FOLDER_ID || is_ancestor(&store, src, dst);
                let res = store.move_folder(src, dst);
                if expect_cycle {
                    assert_eq!(
                        res,
                        Err(BookmarkError::CycleDetected),
                        "expected CycleDetected moving folder {} under {}",
                        src,
                        dst
                    );
                } else {
                    assert!(
                        res.is_ok(),
                        "valid move of folder {} under {} failed: {:?}",
                        src,
                        dst,
                        res
                    );
                }
            }
            4 => {
                // Rename folder.
                let fid = folder_ids[usize::from(a) % folder_ids.len()];
                let new_name = if b % 4 == 0 {
                    String::from("  ")
                } else {
                    format!("Renamed \"{}\" \\ {}", fid, b)
                };
                let _ = store.rename_folder(fid, &new_name);
            }
            5 => {
                // Remove folder (recursive or reparenting).
                let fid = folder_ids[usize::from(a) % folder_ids.len()];
                let recursive = (b & 1) != 0;
                let res = store.remove_folder(fid, recursive);
                if fid == ROOT_FOLDER_ID {
                    assert_eq!(res, Err(BookmarkError::CannotRemoveRoot));
                } else if res.is_ok() {
                    folder_ids.retain(|id| store.folder(*id).is_some());
                    bookmark_ids.retain(|id| store.bookmark(*id).is_some());
                }
            }
            6 | 7 => {
                // Add bookmark (with canonical URL variants and escaping characters).
                let fid = folder_ids[usize::from(a) % folder_ids.len()];
                let url = match b % 6 {
                    0 => format!("https://Example.COM:443/page/{}/", a % 8),
                    1 => format!("https://example.com/page/{}", a % 8),
                    2 => format!("http://docs.sexos.local:80/ref?q={}&k={}", a % 5, b % 5),
                    3 => format!("https://rust-lang.org/learn/{}", b % 6),
                    4 => String::from("   "),
                    _ => format!("https://site-{}.example/path#frag", a % 7),
                };
                let title = match a % 4 {
                    0 => format!("Page \"{}\" \\ {}", a, b),
                    1 => format!("Line1\nLine2\t{}", b),
                    2 => String::new(),
                    _ => format!("Rust Docs Reference {}", b),
                };
                let tag1 = match a % 4 {
                    0 => "Rust",
                    1 => "docs",
                    2 => "  PINNED  ",
                    _ => "web",
                };
                let tag2 = match b % 4 {
                    0 => "reference",
                    1 => "",
                    2 => "kernel",
                    _ => "rust",
                };
                if let Ok(bid) = store.add_bookmark(fid, &url, &title, &[tag1, tag2], now_ms) {
                    if !bookmark_ids.contains(&bid) {
                        bookmark_ids.push(bid);
                    }
                }
            }
            8 => {
                // Move or tag an existing bookmark.
                if !bookmark_ids.is_empty() {
                    let bid = bookmark_ids[usize::from(a) % bookmark_ids.len()];
                    let fid = folder_ids[usize::from(b) % folder_ids.len()];
                    let _ = store.move_bookmark(bid, fid, now_ms);
                    let _ = store.add_tag(bid, "FuzzTag", now_ms);
                    if b & 1 != 0 {
                        let _ = store.remove_tag(bid, "fuzztag", now_ms);
                    }
                }
            }
            _ => {
                // Remove bookmark by ID or query helpers.
                if !bookmark_ids.is_empty() && (b & 1 != 0) {
                    let idx = usize::from(a) % bookmark_ids.len();
                    let bid = bookmark_ids.swap_remove(idx);
                    let _ = store.remove_bookmark(bid);
                } else {
                    let fid = folder_ids[usize::from(a) % folder_ids.len()];
                    let _ = store.subfolders(fid);
                    let _ = store.bookmarks_in_folder(fid);
                    let _ = store.bookmarks_in_subtree(fid);
                    let _ = store.bookmarks_with_tag("rust");
                }
            }
        }
    }

    assert_valid_folder_tree(&store);

    // Explicit self-move cycle check on every folder.
    for fid in &folder_ids {
        assert_eq!(
            store.move_folder(*fid, *fid),
            Err(BookmarkError::CycleDetected)
        );
    }

    // Export / import exact round-trip on the constructed store.
    let exported = store.export_json();
    let restored =
        BookmarkStore::import_json(&exported).expect("structured store export must re-import");
    assert_eq!(restored, store, "BookmarkStore JSON round-trip diverged");
    assert_eq!(restored.export_json(), exported);

    // OmniboxIndex fuzzing: sync bookmarks + record history + suggest.
    let mut omnibox = OmniboxIndex::from_bookmarks(&store);
    let mut history_ts = now_ms;
    for (idx, chunk) in data.chunks(6).take(24).enumerate() {
        let b0 = chunk[0];
        let b1 = chunk.get(1).copied().unwrap_or(0);
        let b2 = chunk.get(2).copied().unwrap_or(0);
        let url = match b0 % 6 {
            0 => format!("https://example.com/page/{}", b1 % 8),
            1 => format!("https://rust-lang.org/learn/{}", b1 % 6),
            2 => format!("https://history-{}.sexos.local/doc", b1 % 10),
            3 => format!("http://docs.sexos.local:80/ref?q={}&k={}", b1 % 5, b2 % 5),
            4 => String::new(),
            _ => format!("https://news.example/{}/{}", idx, b2),
        };
        let title = if b2 & 1 == 0 {
            format!("Visit {} Rust Kernel Docs", b1)
        } else {
            String::new()
        };
        let typed = (b0 & 0x40) != 0;
        let delta = u64::from(b2) * 3_600_000;
        if b0 & 0x80 != 0 {
            history_ts = history_ts.saturating_sub(delta);
        } else {
            history_ts = history_ts.saturating_add(delta);
        }
        omnibox.record_visit(&url, &title, typed, history_ts);
    }

    // Check recency_weight & compute_frecency edge cases.
    let edge_ts = read_u64_le(data, 0);
    let edge_now = read_u64_le(data, 8);
    let rw = recency_weight(edge_ts, edge_now);
    assert!((5..=100).contains(&rw), "recency_weight out of range: {}", rw);
    let _ = compute_frecency(u32::MAX, u32::MAX, edge_ts, true, edge_now);
    let _ = compute_frecency(0, 0, u64::MAX, false, 0);

    // Query OmniboxIndex::suggest with arbitrary queries, timestamps, and limits.
    let query_slice = &data[..data.len().min(64)];
    let raw_query = String::from_utf8_lossy(query_slice);
    let queries = [
        "",
        "   ",
        "rust",
        "example docs",
        "kernel",
        raw_query.as_ref(),
    ];
    let timestamps = [0u64, now_ms, history_ts, edge_now, u64::MAX];
    let raw_limit = usize::from(data.first().copied().unwrap_or(0)) % 64;
    let limits = [0usize, 1, 3, 8, raw_limit, 128];

    for (qi, &query) in queries.iter().enumerate() {
        let ts = timestamps[qi % timestamps.len()];
        let limit = limits[qi % limits.len()];
        let suggestions = omnibox.suggest(query, ts, limit);
        assert!(
            suggestions.len() <= limit,
            "suggest returned {} > limit {}",
            suggestions.len(),
            limit
        );
        if limit == 0 {
            assert!(suggestions.is_empty());
        }

        let mut seen_keys = HashSet::with_capacity(suggestions.len());
        for s in &suggestions {
            match s.source {
                OmniboxSource::Bookmark | OmniboxSource::BookmarkAndHistory => {
                    assert!(s.is_bookmarked, "bookmark source must set is_bookmarked");
                }
                OmniboxSource::History => {
                    assert!(!s.is_bookmarked, "history-only source must not set is_bookmarked");
                }
            }
            let key = normalize_url_key(&s.url);
            assert!(
                seen_keys.insert(key),
                "duplicate canonical URL in omnibox suggestions: {}",
                s.url
            );
        }

        // Verify strict deterministic sort order: score desc, frecency desc, url asc.
        for pair in suggestions.windows(2) {
            let a = &pair[0];
            let b = &pair[1];
            let ord = b
                .score
                .cmp(&a.score)
                .then_with(|| b.frecency.cmp(&a.frecency))
                .then_with(|| a.url.cmp(&b.url));
            assert!(
                ord != Ordering::Greater,
                "omnibox suggestions out of order: {:?} before {:?}",
                a,
                b
            );
        }
    }

    omnibox.clear_history();
    assert!(omnibox.history().is_empty());
}

fn fuzz_color_grade(data: &[u8]) {
    // Identity sanity check.
    let identity_grade = ColorGrade::default();
    assert!(identity_grade.is_identity());
    assert_eq!(GradeLut1D::bake(&identity_grade), GradeLut1D::identity());

    // Build a ColorGrade from fuzz bytes (covering extreme/NaN/Inf/normal floats).
    let grade = ColorGrade {
        exposure_ev: pick_f32(data, 0),
        contrast: pick_f32(data, 5),
        saturation: pick_f32(data, 10),
        temperature: pick_f32(data, 15),
        lift: [pick_f32(data, 20), pick_f32(data, 25), pick_f32(data, 30)],
        gamma: [pick_f32(data, 35), pick_f32(data, 40), pick_f32(data, 45)],
        gain: [pick_f32(data, 50), pick_f32(data, 55), pick_f32(data, 60)],
    };

    let _ = grade.is_identity();
    for ch in 0..=3 {
        for &x in &SPECIAL_FLOATS {
            let _ = grade.eval_channel(ch, x);
        }
    }

    let lut = GradeLut1D::bake(&grade);
    assert!(
        (0..=1024).contains(&lut.saturation_q8),
        "saturation_q8 out of expected range: {}",
        lut.saturation_q8
    );

    // Exercise apply_rgba8 on an arbitrary byte buffer (including non-multiple-of-4 lengths).
    let pixel_slice = if data.len() > 65 {
        &data[65..data.len().min(65 + 2048)]
    } else {
        data
    };
    let mut rgba = pixel_slice.to_vec();
    let num_pixels = rgba.len() / 4;
    let orig_alphas: Vec<u8> = rgba.chunks_exact(4).map(|px| px[3]).collect();
    let tail_start = num_pixels * 4;
    let orig_tail = rgba[tail_start..].to_vec();

    lut.apply_rgba8(&mut rgba);

    // Invariant: alpha channel and any trailing non-pixel bytes are strictly preserved.
    for (i, px) in rgba.chunks_exact(4).enumerate() {
        assert_eq!(
            px[3], orig_alphas[i],
            "apply_rgba8 mutated alpha at pixel {}",
            i
        );
    }
    assert_eq!(
        &rgba[tail_start..],
        orig_tail.as_slice(),
        "apply_rgba8 mutated trailing partial-pixel bytes"
    );

    // Exercise apply_xrgb32 and verify top-byte preservation.
    let mut xrgb: Vec<u32> = pixel_slice
        .chunks_exact(4)
        .map(|px| {
            (u32::from(px[3]) << 24)
                | (u32::from(px[0]) << 16)
                | (u32::from(px[1]) << 8)
                | u32::from(px[2])
        })
        .collect();
    let orig_top: Vec<u32> = xrgb.iter().map(|&p| p & 0xFF00_0000).collect();
    lut.apply_xrgb32(&mut xrgb);
    for (i, &p) in xrgb.iter().enumerate() {
        assert_eq!(
            p & 0xFF00_0000,
            orig_top[i],
            "apply_xrgb32 mutated top byte at pixel {}",
            i
        );
    }

    // Exercise RgbHistogram::from_rgba8 and verify exact pixel-count sum invariants.
    let hist = RgbHistogram::from_rgba8(&rgba);
    let expected_pixels = num_pixels as u64;
    assert_eq!(
        hist.pixel_count, expected_pixels,
        "histogram pixel_count mismatch"
    );

    let r_sum: u64 = hist.r.iter().map(|&c| u64::from(c)).sum();
    let g_sum: u64 = hist.g.iter().map(|&c| u64::from(c)).sum();
    let b_sum: u64 = hist.b.iter().map(|&c| u64::from(c)).sum();
    let l_sum: u64 = hist.luma.iter().map(|&c| u64::from(c)).sum();
    assert_eq!(r_sum, hist.pixel_count, "R histogram bin sum != pixel_count");
    assert_eq!(g_sum, hist.pixel_count, "G histogram bin sum != pixel_count");
    assert_eq!(b_sum, hist.pixel_count, "B histogram bin sum != pixel_count");
    assert_eq!(
        l_sum, hist.pixel_count,
        "Luma histogram bin sum != pixel_count"
    );
    assert!(hist.shadow_clipped_pixels <= hist.pixel_count);
    assert!(hist.highlight_clipped_pixels <= hist.pixel_count);
    assert!(u64::from(hist.peak_bin_count()) <= hist.pixel_count);

    let mean = hist.mean_luma();
    assert!(
        mean.is_finite() && (0.0..=255.0).contains(&mean),
        "mean_luma out of range: {}",
        mean
    );
    let clip = hist.clipping();
    for pct in [
        clip.shadow_clip_pct,
        clip.highlight_clip_pct,
        clip.luma_shadow_clip_pct,
        clip.luma_highlight_clip_pct,
        clip.r_clip_pct.0,
        clip.r_clip_pct.1,
        clip.g_clip_pct.0,
        clip.g_clip_pct.1,
        clip.b_clip_pct.0,
        clip.b_clip_pct.1,
    ] {
        assert!(
            pct.is_finite() && (0.0..=100.0).contains(&pct),
            "clipping percent out of range: {}",
            pct
        );
    }

    // Verify from_xrgb32 matches from_rgba8 on the exact same graded pixels.
    let hist_xrgb = RgbHistogram::from_xrgb32(&xrgb);
    assert_eq!(
        hist_xrgb, hist,
        "RgbHistogram::from_xrgb32 diverged from from_rgba8"
    );
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() {
        return;
    }
    let bounded = &data[..data.len().min(MAX_INPUT_LEN)];
    fuzz_raw_bookmark_json(bounded);
    fuzz_bookmarks_and_omnibox(bounded);
    fuzz_color_grade(bounded);
});
