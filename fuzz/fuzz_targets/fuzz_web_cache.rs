// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_web::cache::{parse_cache_control, AssetCache};
use sex_web::sex_html::layout::{FontKey, Host, Item};
use sex_web::{paint_find_highlights, FindState, SmoothScroll, SmoothScrollConfig, Target};

/// Minimal deterministic layout `Host` for high-throughput fuzzing of `FindState`.
struct FuzzHost;

impl Host for FuzzHost {
    fn text_width(&self, text: &str, font: FontKey) -> i32 {
        let adv = (font.size.max(1) / 2).max(1);
        (text.chars().count().min(4096) as i32).saturating_mul(adv)
    }

    fn metrics(&self, font: FontKey) -> (i32, i32) {
        let s = font.size.clamp(1, 96);
        (s, (s / 4).max(1))
    }

    fn image_size(&self, _src: &str) -> Option<(i32, i32)> {
        None
    }
}

fn split_utf8_chunks(data: &[u8]) -> (&str, &str, &str) {
    let text = core::str::from_utf8(data).unwrap_or("");
    let len = text.len();
    if len == 0 {
        return ("", "", "");
    }
    let mut a = len / 3;
    while a < len && !text.is_char_boundary(a) {
        a += 1;
    }
    let mut b = (len * 2) / 3;
    while b < len && !text.is_char_boundary(b) {
        b += 1;
    }
    if b < a {
        b = a;
    }
    (&text[..a], &text[a..b], &text[b..])
}

fn fuzz_cache(data: &[u8], header: &str, url_part: &str) {
    let default_age = u64::from(data[0]).saturating_mul(1000);
    let parsed = parse_cache_control(header, default_age);
    if header.split(',').any(|p| p.trim().eq_ignore_ascii_case("no-store")) {
        assert!(parsed.is_none(), "no-store directive must forbid caching");
    }

    let budget = 32usize + ((data[0] as usize) * 4);
    let mut cache = AssetCache::new(budget);
    let mut now_ms: u64 = 1000;

    for (idx, chunk) in data.chunks(5).take(32).enumerate() {
        let op = chunk[0] % 5;
        let slot = chunk.get(1).copied().unwrap_or(0) % 6;
        let url = format!("https://fuzz.sexos/{slot}/{}", &url_part[..url_part.len().min(24)]);
        now_ms = now_ms.saturating_add(u64::from(chunk.get(2).copied().unwrap_or(1)) * 50);

        match op {
            0 | 1 => {
                let body_len = (chunk.get(3).copied().unwrap_or(0) as usize) % (budget + 32);
                let max_age = parsed.unwrap_or(u64::from(chunk.get(4).copied().unwrap_or(10)) * 100);
                let etag = if idx % 2 == 0 {
                    Some(format!("\"v{idx}\""))
                } else {
                    None
                };
                let inserted = cache.insert(
                    url,
                    "text/plain",
                    vec![chunk[0]; body_len],
                    etag,
                    now_ms,
                    max_age,
                );
                if body_len > budget {
                    assert!(!inserted, "oversized asset must not be inserted");
                }
            }
            2 => {
                let _ = cache.get_fresh(&url, now_ms);
            }
            3 => {
                let _ = cache.etag_of(&url);
                let _ = cache.revalidate(&url, now_ms, 5_000);
            }
            _ => {
                cache.clear();
                assert_eq!(cache.stats().bytes, 0);
                assert_eq!(cache.stats().entries, 0);
            }
        }

        let stats = cache.stats();
        assert!(
            stats.bytes <= budget,
            "AssetCache byte usage {} exceeded budget {}",
            stats.bytes,
            budget
        );
    }
}

fn fuzz_find(haystack_a: &str, haystack_b: &str, query: &str) {
    let font = FontKey {
        size: 14,
        bold: false,
        italic: false,
        mono: false,
        face: 0,
    };
    let host = FuzzHost;
    let mut page = sex_web::sex_html::render("", 640, 480, &host);
    page.items.push(Item::Text {
        x: 8,
        baseline: 24,
        font,
        color: 0xFF00_0000,
        text: String::from(haystack_a),
        underline: false,
        strike: false,
    });
    page.items.push(Item::Text {
        x: 8,
        baseline: 48,
        font,
        color: 0xFF00_0000,
        text: String::from(haystack_b),
        underline: false,
        strike: false,
    });

    let mut find = FindState::new();
    let count = find.search(&page, &host, query);
    assert_eq!(count, find.count());
    if query.is_empty() {
        assert_eq!(count, 0);
        assert!(find.active_index().is_none());
    } else if count > 0 {
        assert_eq!(find.active_index(), Some(0));
        for m in find.matches() {
            assert!(m.item_index < page.items.len());
            assert!(m.byte_start < m.byte_end);
            assert!(m.w > 0 && m.h > 0);
        }
        let _ = find.next();
        let _ = find.prev();
        let _ = find.select(count.saturating_sub(1));
        let _ = find.scroll_target_y(480);

        let (w, h) = (128, 64);
        let mut pixels = vec![0u32; (w * h) as usize];
        let mut target = Target {
            pixels: &mut pixels,
            width: w,
            height: h,
            scroll: 0,
            premul: false,
            top: 0,
            clip: None,
            stride: w,
        };
        paint_find_highlights(&find, &mut target);
    }
    find.clear();
    assert_eq!(find.count(), 0);
}

fn fuzz_smooth_scroll(data: &[u8]) {
    let max_scroll = f32::from(u16::from_le_bytes([
        data[0],
        data.get(1).copied().unwrap_or(0),
    ]));
    let configs = [SmoothScrollConfig::default(), SmoothScrollConfig::clamped()];

    for cfg in configs {
        let mut sc = SmoothScroll::with_config(max_scroll, cfg);

        // NaN / Inf inputs must never poison controller state.
        sc.impulse(f32::NAN);
        sc.impulse(f32::INFINITY);
        sc.impulse(f32::NEG_INFINITY);
        sc.scroll_to(f32::NAN);
        sc.scroll_to(f32::INFINITY);
        let _ = sc.step(f32::NAN);
        let _ = sc.step(f32::INFINITY);
        let _ = sc.step(-0.5);
        assert!(sc.position().is_finite());
        assert!(sc.velocity().is_finite());

        for chunk in data.chunks(3).take(64) {
            let op = chunk[0] % 6;
            let raw = i16::from_le_bytes([
                chunk.get(1).copied().unwrap_or(0),
                chunk.get(2).copied().unwrap_or(0),
            ]);
            let val = f32::from(raw) * 0.25;

            match op {
                0 => sc.impulse(val),
                1 => sc.scroll_to(val),
                2 => sc.jump_to(val),
                3 => sc.set_bounds(val.abs()),
                4 => sc.stop(),
                _ => {
                    let dt = (f32::from(chunk.get(1).copied().unwrap_or(16)) + 1.0) / 1000.0;
                    let _ = sc.step(dt);
                }
            }

            let dt = 1.0 / 60.0;
            let _ = sc.step(dt);

            let pos = sc.position();
            let vel = sc.velocity();
            assert!(pos.is_finite(), "SmoothScroll position became non-finite: {pos}");
            assert!(vel.is_finite(), "SmoothScroll velocity became non-finite: {vel}");
            if !cfg.bounce {
                assert!(
                    pos >= 0.0 && pos <= sc.max_scroll(),
                    "clamped SmoothScroll escaped [0, {}]: {pos}",
                    sc.max_scroll()
                );
            } else {
                let bound = sc.max_scroll() + cfg.max_overscroll + 1.0;
                assert!(
                    pos >= -(cfg.max_overscroll + 1.0) && pos <= bound,
                    "bouncing SmoothScroll exceeded overscroll envelope: {pos}"
                );
            }
        }
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > 16_384 {
        return;
    }

    let (a, b, c) = split_utf8_chunks(data);
    fuzz_cache(data, a, b);
    fuzz_find(a, b, c);
    fuzz_smooth_scroll(data);
});
