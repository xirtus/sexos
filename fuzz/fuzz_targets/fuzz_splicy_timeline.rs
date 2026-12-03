// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_web::devtools::{
    BoxModel, BoxRect, ConsoleLevel, DevTools, EdgeInsets, ResourceKind,
};
use sex_web::service_worker::{
    normalize_cache_key, normalize_scope, CacheStorage, CachedResponse, FetchError, FetchStrategy,
    ServiceWorkerEngine, SwState,
};
use splicy::keyframe_curves::{
    evaluate_cubic_bezier, evaluate_curve, AnimProperty, BezierHandles, ClipKeyframes,
    CurveInterpolation, Keyframe,
};
use splicy::timeline_edit::{
    solve_three_column_layout, EditTrackKind, KeyCode, MagneticTimeline, Modifiers,
    ShortcutDecoder, ThreeColumnConfig, TrimMode,
};

const MAX_INPUT_LEN: usize = 8192;

const ALL_TRIM_MODES: [TrimMode; 5] = [
    TrimMode::Ripple,
    TrimMode::Roll,
    TrimMode::Slip,
    TrimMode::Slide,
    TrimMode::Standard,
];

const ALL_TRACK_KINDS: [EditTrackKind; 4] = [
    EditTrackKind::Video,
    EditTrackKind::Audio,
    EditTrackKind::Subtitle,
    EditTrackKind::Effects,
];

const ALL_ANIM_PROPS: [AnimProperty; 11] = [
    AnimProperty::PosX,
    AnimProperty::PosY,
    AnimProperty::Scale,
    AnimProperty::Rotation,
    AnimProperty::Opacity,
    AnimProperty::Volume,
    AnimProperty::Crop,
    AnimProperty::CropLeft,
    AnimProperty::CropRight,
    AnimProperty::CropTop,
    AnimProperty::CropBottom,
];

const ALL_RESOURCE_KINDS: [ResourceKind; 8] = [
    ResourceKind::Document,
    ResourceKind::Stylesheet,
    ResourceKind::Script,
    ResourceKind::Image,
    ResourceKind::Font,
    ResourceKind::Fetch,
    ResourceKind::Media,
    ResourceKind::Other,
];

const ALL_CONSOLE_LEVELS: [ConsoleLevel; 3] = [
    ConsoleLevel::Log,
    ConsoleLevel::Warn,
    ConsoleLevel::Error,
];

const ALL_FETCH_STRATEGIES: [FetchStrategy; 3] = [
    FetchStrategy::CacheFirst,
    FetchStrategy::NetworkFirst,
    FetchStrategy::StaleWhileRevalidate,
];

const ALL_SW_STATES: [SwState; 5] = [
    SwState::Installing,
    SwState::Installed,
    SwState::Activating,
    SwState::Activated,
    SwState::Redundant,
];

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

    fn next_i16(&mut self) -> i16 {
        self.next_u16() as i16
    }

    fn next_u32(&mut self) -> u32 {
        let mut buf = [0u8; 4];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        u32::from_le_bytes(buf)
    }

    fn next_raw_f32(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_scaled_f32(&mut self, scale: f32) -> f32 {
        (self.next_i16() as f32 / 32768.0) * scale
    }

    fn next_ident(&mut self, max_len: usize) -> String {
        let len = (self.next_u8() as usize) % (max_len + 1);
        let mut s = String::with_capacity(len);
        for _ in 0..len {
            let b = self.next_u8();
            s.push((b'a' + (b % 26)) as char);
        }
        s
    }

    fn next_url(&mut self) -> String {
        let scheme = match self.next_u8() % 4 {
            0 => "https://",
            1 => "http://",
            2 => "https://",
            _ => "",
        };
        let host = match self.next_u8() % 3 {
            0 => "app.example.test",
            1 => "cdn.example.test",
            _ => "localhost:8080",
        };
        let seg1 = self.next_ident(6);
        let seg2 = self.next_ident(6);
        if self.next_bool() {
            format!("{scheme}{host}/{seg1}/{seg2}?v={}", self.next_u8())
        } else {
            format!("{scheme}{host}/{seg1}/{seg2}")
        }
    }

    fn next_bytes(&mut self, max_len: usize) -> Vec<u8> {
        let len = (self.next_u8() as usize) % (max_len + 1);
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(self.next_u8());
        }
        out
    }
}

fn fuzz_timeline_edit(cur: &mut ByteCursor<'_>) {
    let fps_num = match cur.next_u8() % 4 {
        0 => 24,
        1 => 30000,
        2 => 60,
        _ => cur.next_u8() as u32,
    };
    let fps_den = match cur.next_u8() % 4 {
        0 => 1,
        1 => 1001,
        2 => 0,
        _ => cur.next_u8() as u32,
    };
    let mut tl = MagneticTimeline::new(fps_num, fps_den);
    tl.link_sync = cur.next_bool();

    let v_track = tl.add_track(EditTrackKind::Video, "V1", cur.next_bool());
    let a_track = tl.add_track(EditTrackKind::Audio, "A1", cur.next_bool());
    let extra_kind = ALL_TRACK_KINDS[cur.next_u8() as usize % ALL_TRACK_KINDS.len()];
    let x_track = tl.add_track(extra_kind, "X1", cur.next_bool());
    let tracks = [v_track, a_track, x_track];

    let mut clip_ids: Vec<u64> = Vec::new();

    // Seed initial clips (both standalone and linked A/V).
    let init_clips = 1 + (cur.next_u8() as usize % 6);
    let mut cursor_frame: u64 = 0;
    for i in 0..init_clips {
        let src_dur = 20 + (cur.next_u16() as u64 % 500);
        let src_in = (cur.next_u8() as u64) % (src_dur / 2).max(1);
        let clip_len = 5 + ((cur.next_u8() as u64) % (src_dur - src_in).max(1));
        let src_out = (src_in + clip_len).min(src_dur);
        if i % 2 == 0 {
            if let Ok((vid, aid, _grp)) = tl.add_linked_av_clip(
                v_track,
                a_track,
                i as u32,
                cursor_frame,
                src_in,
                src_out,
                src_dur,
            ) {
                clip_ids.push(vid);
                clip_ids.push(aid);
                cursor_frame = cursor_frame.saturating_add(src_out.saturating_sub(src_in));
            }
        } else {
            let tid = tracks[cur.next_u8() as usize % tracks.len()];
            if let Ok(cid) = tl.add_clip(tid, i as u32, cursor_frame, src_in, src_out, src_dur, None)
            {
                clip_ids.push(cid);
                cursor_frame = cursor_frame.saturating_add(src_out.saturating_sub(src_in));
            }
        }
    }

    // Run arbitrary edit operations (ripple/roll/slip/slide/standard trims, splits, deletes, undo/redo).
    let ops = 1 + (cur.next_u8() as usize % 24);
    for _ in 0..ops {
        let cid = if !clip_ids.is_empty() {
            clip_ids[cur.next_u8() as usize % clip_ids.len()]
        } else {
            cur.next_u8() as u64
        };
        let mode = ALL_TRIM_MODES[cur.next_u8() as usize % ALL_TRIM_MODES.len()];
        let delta = (cur.next_i16() as i64) / 64;
        match cur.next_u8() % 10 {
            0 => {
                let _ = tl.drag_trim_in(cid, delta, mode);
            }
            1 => {
                let _ = tl.drag_trim_out(cid, delta, mode);
            }
            2 => {
                let frame = (cur.next_u16() as u64) % (tl.duration().max(1) + 16);
                if let Ok((l, r)) = tl.blade_split(cid, frame) {
                    clip_ids.push(l);
                    clip_ids.push(r);
                }
            }
            3 => {
                let frame = (cur.next_u16() as u64) % (tl.duration().max(1) + 16);
                let pairs = tl.blade_split_all_at(frame);
                for (l, r) in pairs {
                    clip_ids.push(l);
                    clip_ids.push(r);
                }
            }
            4 => {
                let _ = tl.ripple_delete(cid);
            }
            5 => {
                tl.close_magnetic_gaps();
            }
            6 => {
                let _ = tl.undo();
            }
            7 => {
                let _ = tl.redo();
            }
            8 => {
                tl.link_sync = !tl.link_sync;
                let _ = tl.undo_depth();
                let _ = tl.redo_depth();
            }
            _ => {
                let _ = tl.clip(cid);
                let tid = tracks[cur.next_u8() as usize % tracks.len()];
                if let Some(tr) = tl.track(tid) {
                    let _ = tr.clip_index_at(cur.next_u16() as u64);
                }
            }
        }
    }

    // Exercise J/K/L transport and NLE keyboard shortcut decoder.
    let mut decoder = ShortcutDecoder::default();
    let key_ops = 1 + (cur.next_u8() as usize % 20);
    let keys = [
        KeyCode::J,
        KeyCode::K,
        KeyCode::L,
        KeyCode::I,
        KeyCode::O,
        KeyCode::B,
        KeyCode::V,
        KeyCode::Z,
        KeyCode::Y,
        KeyCode::R,
        KeyCode::T,
        KeyCode::A,
        KeyCode::M,
        KeyCode::X,
        KeyCode::Space,
        KeyCode::Left,
        KeyCode::Right,
        KeyCode::Home,
        KeyCode::End,
        KeyCode::Backspace,
        KeyCode::Delete,
        KeyCode::from_ascii((cur.next_u8() % 95 + 32) as char),
    ];
    for _ in 0..key_ops {
        let key = keys[cur.next_u8() as usize % keys.len()];
        let mods = Modifiers {
            ctrl: cur.next_bool(),
            cmd: cur.next_bool(),
            shift: cur.next_bool(),
            alt: cur.next_bool(),
        };
        if cur.next_bool() {
            let _ = decoder.decode(key, mods);
        } else {
            decoder.key_up(key);
        }
    }

    // Exercise 3-column layout solver with arbitrary/extreme viewport dimensions.
    let cfg = ThreeColumnConfig {
        toolbar_h: cur.next_i16() as i32 / 256,
        status_h: cur.next_i16() as i32 / 256,
        gutter: cur.next_i16() as i32 / 1024,
        media_bin_ratio: cur.next_scaled_f32(1.5),
        inspector_ratio: cur.next_scaled_f32(1.5),
        timeline_ratio: cur.next_scaled_f32(1.5),
        ai_chat_ratio: cur.next_scaled_f32(1.5),
        media_bin_open: cur.next_bool(),
        inspector_open: cur.next_bool(),
        ai_chat_open: cur.next_bool(),
        ..ThreeColumnConfig::default()
    };
    let layout = solve_three_column_layout(cur.next_i16() as i32, cur.next_i16() as i32, &cfg);
    let _ = layout.hit_test(cur.next_i16() as i32, cur.next_i16() as i32);
}

fn fuzz_keyframe_curves(cur: &mut ByteCursor<'_>) {
    // 1. Direct cubic Bezier and curve evaluation with arbitrary/raw floats.
    let handles = BezierHandles::new(
        cur.next_raw_f32(),
        cur.next_raw_f32(),
        cur.next_raw_f32(),
        cur.next_raw_f32(),
    );
    let u = f64::from(cur.next_raw_f32());
    let _ = evaluate_cubic_bezier(u, handles);

    let interp_choices = [
        CurveInterpolation::Linear,
        CurveInterpolation::Hold,
        CurveInterpolation::EaseIn,
        CurveInterpolation::EaseOut,
        CurveInterpolation::EaseInOut,
        CurveInterpolation::Bezier(handles),
    ];
    for &interp in &interp_choices {
        let _ = evaluate_curve(u, interp);
    }

    // 2. ClipKeyframes insertion, removal, shifting, evaluation, and curve sampling.
    let mut clip_kf = ClipKeyframes::new();
    let op_count = 1 + (cur.next_u8() as usize % 24);
    for _ in 0..op_count {
        let prop = ALL_ANIM_PROPS[cur.next_u8() as usize % ALL_ANIM_PROPS.len()];
        match cur.next_u8() % 6 {
            0 | 1 => {
                let frame = cur.next_u16() as u64 % 2000;
                let value = cur.next_scaled_f32(1000.0);
                let interp = interp_choices[cur.next_u8() as usize % interp_choices.len()];
                clip_kf.set_keyframe(prop, Keyframe::new(frame, value, interp));
            }
            2 => {
                let frame = cur.next_u16() as u64 % 2000;
                let _ = clip_kf.remove_keyframe(prop, frame);
            }
            3 => {
                let from = cur.next_u16() as u64 % 2000;
                let delta = cur.next_i16() as i64;
                clip_kf.shift_after(from, delta);
            }
            4 => {
                let frame = cur.next_u16() as u64 % 2000;
                let _ = clip_kf.evaluate(prop, frame);
                let _ = clip_kf.evaluate_all(frame);
            }
            _ => {
                let sub = f64::from(cur.next_scaled_f32(2000.0));
                let _ = clip_kf.evaluate_subframe(prop, sub);
                if let Some(track) = clip_kf.track(prop) {
                    let start = cur.next_u16() as u64 % 2000;
                    let end = cur.next_u16() as u64 % 2000;
                    let samples = (cur.next_u8() as usize) % 32;
                    let _ = track.sample_curve(start, end, samples);
                }
            }
        }
    }
}

fn fuzz_devtools(cur: &mut ByteCursor<'_>) {
    let mut dt = DevTools::new();

    // 1. DOM box inspector.
    let box_ops = 1 + (cur.next_u8() as usize % 12);
    for i in 0..box_ops {
        let node_id = (cur.next_u8() as usize) % 8;
        let rect = BoxRect::new(
            cur.next_i16() as i32,
            cur.next_i16() as i32,
            cur.next_i16() as i32,
            cur.next_i16() as i32,
        );
        let pad = EdgeInsets::new(
            cur.next_u8() as i32 % 32,
            cur.next_u8() as i32 % 32,
            cur.next_u8() as i32 % 32,
            cur.next_u8() as i32 % 32,
        );
        let border = EdgeInsets::uniform(cur.next_u8() as i32 % 16);
        let margin = EdgeInsets::symmetric(cur.next_u8() as i32 % 24, cur.next_u8() as i32 % 24);
        let tag = cur.next_ident(6);
        let model = if i % 2 == 0 {
            BoxModel::from_content_box(node_id, tag, rect, pad, border, margin)
        } else {
            BoxModel::from_border_box(node_id, tag, rect, pad, border, margin)
        }
        .with_id(cur.next_ident(6))
        .with_classes([cur.next_ident(5), cur.next_ident(5)]);

        dt.inspector.upsert(model);
        if cur.next_bool() {
            dt.inspector.select(Some(node_id));
            let _ = dt.inspector.selected();
        }
        let _ = dt
            .inspector
            .hit_test(cur.next_i16() as i32, cur.next_i16() as i32);
        if cur.next_u8() % 5 == 0 {
            let _ = dt.inspector.remove(node_id);
        }
    }

    // 2. Network waterfall.
    let req_ops = 1 + (cur.next_u8() as usize % 12);
    let mut req_ids = Vec::new();
    for _ in 0..req_ops {
        let kind = ALL_RESOURCE_KINDS[cur.next_u8() as usize % ALL_RESOURCE_KINDS.len()];
        let id = dt
            .network
            .begin_request(cur.next_url(), "GET", kind, cur.next_u32() as u64);
        req_ids.push(id);
        let _ = dt.network.record_timings(
            id,
            cur.next_u16() as u64,
            cur.next_u16() as u64,
            cur.next_u16() as u64,
            cur.next_u16() as u64,
        );
        if cur.next_bool() {
            let _ = dt.network.finish_request(
                id,
                200 + (cur.next_u8() as u16 % 400),
                cur.next_u16() as usize,
                cur.next_bool(),
            );
        } else {
            let _ = dt.network.mark_blocked(id);
        }
    }
    let _ = dt.network.summary();
    let _ = dt.network.slowest(4);
    let _ = dt
        .network
        .filter_by_kind(ALL_RESOURCE_KINDS[cur.next_u8() as usize % ALL_RESOURCE_KINDS.len()]);

    // 3. Console ring.
    let log_ops = 1 + (cur.next_u8() as usize % 10);
    for _ in 0..log_ops {
        let level = ALL_CONSOLE_LEVELS[cur.next_u8() as usize % ALL_CONSOLE_LEVELS.len()];
        dt.console.push(
            level,
            cur.next_ident(12),
            cur.next_ident(8),
            cur.next_u16() as u32,
            cur.next_u32() as u64,
        );
    }
    let _ = dt.console.counts();
    let _ = dt.console.filter_level(ConsoleLevel::Error);

    // 4. Flame profiler.
    let span_ops = 1 + (cur.next_u8() as usize % 12);
    let mut open_spans = Vec::new();
    let mut now_us: u64 = 0;
    for _ in 0..span_ops {
        now_us = now_us.saturating_add(cur.next_u16() as u64);
        if open_spans.is_empty() || cur.next_bool() {
            let sid = dt
                .profiler
                .begin_span(cur.next_ident(8), cur.next_ident(6), now_us);
            open_spans.push(sid);
        } else {
            let idx = (cur.next_u8() as usize) % open_spans.len();
            let sid = open_spans.swap_remove(idx);
            let _ = dt.profiler.end_span(sid, now_us);
        }
    }
    let _ = dt.profiler.active_depth();
    let _ = dt.profiler.total_profiled_us();
    let _ = dt.profiler.top_hotspots(4);
    let _ = dt.profiler.top_hotspots_by_total(4);

    if cur.next_bool() {
        dt.clear_all();
    }
}

fn fuzz_service_worker(cur: &mut ByteCursor<'_>) {
    // 1. Direct URL/scope normalization on arbitrary strings.
    let raw_url = cur.next_url();
    let _ = normalize_scope(&raw_url);
    let _ = normalize_cache_key(&raw_url, cur.next_bool());
    let garbage = cur.next_ident(16);
    let _ = normalize_scope(&garbage);
    let _ = normalize_cache_key(&garbage, true);

    // 2. ServiceWorkerEngine registration, scope matching, route overrides, and cache routing.
    let mut engine = ServiceWorkerEngine::new();
    engine.caches = CacheStorage::with_bucket_budget(64 + (cur.next_u16() as usize % 2048));
    engine.offline = cur.next_bool();

    let reg_count = 1 + (cur.next_u8() as usize % 4);
    let mut scopes = Vec::with_capacity(reg_count);
    for i in 0..reg_count {
        let scope = if i == 0 {
            "https://app.example.test/".to_string()
        } else {
            format!("https://app.example.test/{}/", cur.next_ident(5))
        };
        let script = format!("https://app.example.test/sw{i}.js");
        let cache_name = format!("cache-{}", cur.next_u8() % 3);
        let strat = ALL_FETCH_STRATEGIES[cur.next_u8() as usize % ALL_FETCH_STRATEGIES.len()];
        if let Ok(reg) = engine.register(&scope, &script, cache_name, strat) {
            let rule_strat =
                ALL_FETCH_STRATEGIES[cur.next_u8() as usize % ALL_FETCH_STRATEGIES.len()];
            reg.add_route(
                format!("/{}", cur.next_ident(4)),
                rule_strat,
                if cur.next_bool() {
                    Some("override-cache".to_string())
                } else {
                    None
                },
            );
            scopes.push(scope);
        }
    }

    for scope in &scopes {
        let st = ALL_SW_STATES[cur.next_u8() as usize % ALL_SW_STATES.len()];
        let _ = engine.registry.set_state(scope, st);
    }
    // Ensure at least the first scope is Activated if present so fetch exercises routing.
    if let Some(first) = scopes.first() {
        if cur.next_bool() {
            let _ = engine.registry.set_state(first, SwState::Activated);
        }
    }

    let fetch_ops = 1 + (cur.next_u8() as usize % 14);
    for _ in 0..fetch_ops {
        let url = cur.next_url();
        let net_mode = cur.next_u8() % 4;
        let body = cur.next_bytes(32);
        let stored_at = cur.next_u32() as u64;
        let max_age = cur.next_u16() as u64;
        let etag = cur.next_ident(6);
        let _ = engine.fetch(&url, |u| match net_mode {
            0 | 1 => Ok(CachedResponse::new(u, 200, "text/plain", body, stored_at)
                .with_max_age_ms(max_age)
                .with_etag(etag)),
            2 => Err(FetchError::Offline),
            _ => Err(FetchError::HttpError(503)),
        });

        // Toggle offline or mutate CacheStorage directly.
        match cur.next_u8() % 5 {
            0 => engine.offline = !engine.offline,
            1 => {
                let _ = engine.caches.match_request(&url);
            }
            2 => {
                let _ = engine.caches.delete("cache-0", &url);
            }
            3 => {
                let _ = engine.registry.match_scope(&url);
            }
            _ => {
                let _ = engine.caches.total_bytes();
                let _ = engine.caches.keys();
            }
        }
    }

    if let Some(last) = scopes.last() {
        let _ = engine.registry.unregister(last);
    }
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }
    let mut cur = ByteCursor::new(data);
    match cur.next_u8() % 5 {
        0 => fuzz_timeline_edit(&mut cur),
        1 => fuzz_keyframe_curves(&mut cur),
        2 => fuzz_devtools(&mut cur),
        3 => fuzz_service_worker(&mut cur),
        _ => {
            fuzz_timeline_edit(&mut cur);
            fuzz_keyframe_curves(&mut cur);
            fuzz_devtools(&mut cur);
            fuzz_service_worker(&mut cur);
        }
    }
});
