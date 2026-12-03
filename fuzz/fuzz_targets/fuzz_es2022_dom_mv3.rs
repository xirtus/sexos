// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_html::css_animations::{
    classify_property_dirty_flags, AnimatedValue, AnimationTimeline, FillMode, IterationCount,
    Keyframe, KeyframeTrack, PlaybackDirection, Rgba, StepPosition, TimingFunction, Transform2d,
};
use sex_html::dom::{Dom, Kind, NodeId};
use sex_html::mutation_range::{
    compare_points, node_length, BoundaryPoint, DomRange, DomSelection, MutationObserver,
    MutationObserverHub, MutationObserverInit,
};
use sex_html::parse;
use sex_js::collections_proxy::{
    same_value_zero, DateTimeParts, DateTimeStyle, IntlDateTimeFormat, IntlNumberFormat, JsMap,
    JsProxy, JsSet, JsWeakMap, ProxyHandler, ProxyTarget, Reflect,
};
use sex_js::es2022_compiler::{
    execute_chunk_with_exceptions, Es2022Compiler, GeneratorState,
};
use sex_js::fast_vm::{FastVm, VmConfig, VmValue};
use sex_web::history_clipboard::{
    percent_decode_form, percent_encode_form, ClipboardApi, ClipboardContext, ClipboardLease,
    HistoryStack, ScrollRestoration, UrlSearchParams,
};
use sex_web::mv3_extensions::{
    is_privileged_scheme, is_privileged_url, CollarExtensionGrant, DnrRequest, DnrResourceType,
    ExtensionManifest, ExtensionRegistry, HostPermission, RunAt,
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

    fn next_i64(&mut self) -> i64 {
        let mut buf = [0u8; 8];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        i64::from_le_bytes(buf)
    }

    fn next_raw_f32(&mut self) -> f32 {
        f32::from_bits(self.next_u32())
    }

    fn next_raw_f64(&mut self) -> f64 {
        f64::from_bits(self.next_i64() as u64)
    }

    fn next_unit_f32(&mut self) -> f32 {
        self.next_u8() as f32 / 255.0
    }

    fn next_bytes(&mut self, max_len: usize) -> &'a [u8] {
        let avail = self.data.len().saturating_sub(self.pos);
        let len = (self.next_u8() as usize).min(max_len).min(avail);
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        slice
    }

    fn next_string(&mut self, max_len: usize) -> String {
        String::from_utf8_lossy(self.next_bytes(max_len)).into_owned()
    }
}

fn next_vm_value(c: &mut ByteCursor<'_>) -> VmValue {
    match c.next_u8() % 7 {
        0 => VmValue::Undefined,
        1 => VmValue::Null,
        2 => VmValue::Bool(c.next_bool()),
        3 => VmValue::Int(i64::from(c.next_i16())),
        4 => VmValue::Float(c.next_raw_f64()),
        5 => VmValue::Float(-0.0),
        _ => VmValue::Float(f64::NAN),
    }
}

fn fuzz_es2022_compiler(data: &[u8]) {
    if data.is_empty() {
        return;
    }

    let mut cfg = VmConfig::default();
    cfg.fuel_budget = 256;
    cfg.max_call_depth = 8;
    let mut vm = FastVm::with_config(cfg);

    let src = String::from_utf8_lossy(&data[..data.len().min(1024)]);
    let mut compiler = Es2022Compiler::new();
    if let Ok(chunk) = compiler.compile(&src, &mut vm) {
        let _ = chunk.to_fast_function();
        let _ = chunk.register_on_vm(&mut vm);
        let _ = chunk.find_handler(0);
        let _ = chunk.find_class("A");
        let _ = chunk.is_subclass_of("B", "A");
        let args = [VmValue::Int(1), VmValue::Bool(true)];
        let _ = execute_chunk_with_exceptions(&mut vm, &chunk, &args);

        let mut gen = GeneratorState::new(chunk, &args);
        let _ = gen.status();
        let _ = gen.next(&mut vm, VmValue::Int(0));
        let _ = gen.return_val(&mut vm, VmValue::Int(42));
        let _ = gen.throw(&mut vm, VmValue::Int(99));
    }
}

fn fuzz_collections_proxy(c: &mut ByteCursor<'_>) {
    // 1. JsMap & same_value_zero
    let mut map = JsMap::new();
    let ops = (c.next_u8() % 12) as usize + 1;
    for _ in 0..ops {
        let k = next_vm_value(c);
        let v = next_vm_value(c);
        let _ = same_value_zero(k, v);
        match c.next_u8() % 4 {
            0 => {
                map.set(k, v);
            }
            1 => {
                let _ = map.get(k);
                let _ = map.has(k);
            }
            2 => {
                let _ = map.delete(k);
            }
            _ => {
                let _ = map.size();
                let _ = map.is_empty();
            }
        }
    }
    let _ = map.keys();
    let _ = map.values();
    let _ = map.entries();
    let mut seen = 0usize;
    map.for_each(|_, _| seen += 1);
    map.clear();

    // 2. JsSet + set algebra
    let mut set_a = JsSet::new();
    let mut set_b = JsSet::new();
    for _ in 0..((c.next_u8() % 8) as usize + 1) {
        let v = next_vm_value(c);
        set_a.add(v);
        if c.next_bool() {
            set_b.add(v);
        }
    }
    let _ = set_a.union(&set_b);
    let _ = set_a.intersection(&set_b);
    let _ = set_a.difference(&set_b);
    let _ = set_a.values();
    let _ = set_a.entries();
    let _ = set_a.delete(next_vm_value(c));
    set_a.clear();

    // 3. JsWeakMap
    let mut wm = JsWeakMap::new();
    let mut vm_gc = FastVm::new();
    let mut alive_ref = vm_gc.alloc_object();
    for _ in 0..((c.next_u8() % 6) as usize + 1) {
        let r = vm_gc.alloc_object();
        wm.set(r, next_vm_value(c));
        let _ = wm.get(r);
        let _ = wm.has(r);
        alive_ref = r;
    }
    let _ = wm.sweep_dead(|r| r == alive_ref);
    let _ = (wm.len(), wm.is_empty());

    // 4. ProxyTarget + Reflect + JsProxy (standard & revocable)
    let mut target = ProxyTarget::new()
        .with_callable(Box::new(|args: &[VmValue]| Ok(VmValue::Int(args.len() as i64))))
        .with_constructible(Box::new(|_: &[VmValue]| Ok(ProxyTarget::new())));
    let prop_a = c.next_string(16);
    let prop_b = c.next_string(16);
    let _ = Reflect::set(&mut target, &prop_a, next_vm_value(c));
    let _ = Reflect::get(&target, &prop_a);
    let _ = Reflect::has(&target, &prop_a);
    let _ = Reflect::own_keys(&target);
    let _ = Reflect::apply(&target, &[VmValue::Int(3)]);
    let _ = Reflect::construct(&target, &[]);
    let _ = Reflect::delete_property(&mut target, &prop_b);

    let mut handler = ProxyHandler::default();
    if c.next_bool() {
        handler.get = Some(Box::new(|t, p| Ok(Reflect::get(t, p))));
    }
    if c.next_bool() {
        handler.has = Some(Box::new(|t, p| Ok(Reflect::has(t, p))));
    }
    let (mut proxy, revoke) = JsProxy::revocable(target, handler);
    let _ = proxy.set(&prop_a, VmValue::Int(7));
    let _ = proxy.get(&prop_a);
    let _ = proxy.has(&prop_a);
    let _ = proxy.apply(&[VmValue::Bool(true)]);
    let _ = proxy.construct(&[]);
    let _ = proxy.delete_property(&prop_a);
    let _ = proxy.target().is_ok();
    if c.next_bool() {
        revoke.revoke();
        let _ = (revoke.is_revoked(), proxy.is_revoked());
        let _ = proxy.get(&prop_a);
        let _ = proxy.set(&prop_a, VmValue::Null);
    }

    // 5. IntlNumberFormat & IntlDateTimeFormat
    let locale = c.next_string(12);
    let curr = c.next_string(6);
    let nf = IntlNumberFormat::new(&locale);
    let _ = nf.format_i64(c.next_i64());
    let _ = nf.format_f64(c.next_raw_f64());
    let cf = IntlNumberFormat::currency(&locale, &curr);
    let _ = cf.format_f64(c.next_raw_f64());
    let pf = IntlNumberFormat::percent(&locale);
    let _ = pf.format_f64(c.next_raw_f64());

    let epoch_ms = c.next_i64();
    let parts = DateTimeParts::from_epoch_ms(epoch_ms);
    let style = match c.next_u8() % 3 {
        0 => DateTimeStyle::Short,
        1 => DateTimeStyle::Medium,
        _ => DateTimeStyle::Long,
    };
    let dtf = IntlDateTimeFormat::with_styles(&locale, Some(style), Some(style));
    let _ = dtf.format_epoch_ms(epoch_ms);
    let _ = dtf.format_parts(parts);
    let _ = IntlDateTimeFormat::new(&locale).format_epoch_ms(epoch_ms);
}

fn fuzz_mutation_range(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let mut dom = if c.next_bool() {
        let html = String::from_utf8_lossy(&raw[..raw.len().min(256)]);
        parse::parse(&html)
    } else {
        Dom::new()
    };

    let container = dom.add(
        Dom::ROOT,
        Kind::Element {
            tag: String::from("div"),
            attrs: vec![(String::from("id"), String::from("root"))],
        },
    );
    let child_a = dom.add(
        container,
        Kind::Element {
            tag: String::from("span"),
            attrs: vec![(String::from("class"), String::from("a"))],
        },
    );
    let text_a = dom.add(child_a, Kind::Text(c.next_string(24)));
    let child_b = dom.add(
        container,
        Kind::Element {
            tag: String::from("p"),
            attrs: Vec::new(),
        },
    );
    let text_b = dom.add(child_b, Kind::Text(c.next_string(24)));

    // MutationObserverInit validation & standalone MutationObserver
    let mut init = MutationObserverInit::new()
        .with_child_list(c.next_bool())
        .with_attributes(c.next_bool())
        .with_character_data(c.next_bool())
        .with_subtree(c.next_bool())
        .with_attribute_old_value(c.next_bool())
        .with_character_data_old_value(c.next_bool());
    if c.next_bool() {
        init = init.with_attribute_filter(["class", "data-x"]);
    }
    let _ = init.validate();

    let mut obs = MutationObserver::new();
    let _ = obs.observe(container, init.clone());
    let _ = obs.is_observing(container);
    obs.queue_child_list(&dom, container, vec![child_a], Vec::new(), None, None);
    obs.queue_attribute(&dom, child_a, "class", Some("a"));
    obs.queue_character_data(&dom, text_a, Some("old"));
    let _ = (obs.has_pending_records(), obs.pending_count());
    let _ = obs.flush_to(|_| {});
    let _ = obs.take_records();
    obs.disconnect();

    // MutationObserverHub
    let mut hub = MutationObserverHub::new();
    let oid = hub.register(|_recs| {});
    let valid_init = MutationObserverInit::new()
        .with_child_list(true)
        .with_attributes(true)
        .with_character_data(true)
        .with_subtree(true);
    let _ = hub.observe(oid, container, valid_init);
    hub.set_attribute(&mut dom, child_a, "data-x", &c.next_string(12));
    hub.remove_attribute(&mut dom, child_a, "data-x");
    hub.set_character_data(&mut dom, text_a, &c.next_string(20));
    let extra = dom.add(
        Dom::ROOT,
        Kind::Element {
            tag: String::from("em"),
            attrs: Vec::new(),
        },
    );
    let _ = hub.append_child(&mut dom, container, extra);
    let _ = hub.remove_child(&mut dom, extra);
    let _ = hub.is_microtask_queued();
    let _ = hub.flush_microtasks();
    let _ = hub.take_records(oid);
    let _ = hub.disconnect(oid);

    // DomRange & DomSelection
    let nodes = [Dom::ROOT, container, child_a, text_a, child_b, text_b];
    let n0 = nodes[(c.next_u8() as usize) % nodes.len()];
    let n1 = nodes[(c.next_u8() as usize) % nodes.len()];
    let off0 = (c.next_u8() % 16) as usize;
    let off1 = (c.next_u8() % 16) as usize;
    let _ = node_length(&dom, n0);
    let _ = compare_points(&dom, BoundaryPoint::new(n0, off0), BoundaryPoint::new(n1, off1));

    let mut range = DomRange::new(container);
    let _ = range.set_start(&dom, n0, off0);
    let _ = range.set_end(&dom, n1, off1);
    let _ = range.common_ancestor_container(&dom);
    let _ = range.extract_text(&dom);
    let _ = range.is_collapsed();

    let mut sel = DomSelection::new();
    let _ = sel.set_base_and_extent(&dom, n0, off0, n1, off1);
    let _ = (sel.range_count(), sel.is_collapsed(), sel.is_backward(&dom));
    let _ = sel.selected_text(&dom);
    let _ = sel.extend(&dom, n1, off1);
    let _ = sel.collapse(&dom, n0, off0);
    let _ = sel.add_range(&dom, range.clone());
    if c.next_bool() {
        let _ = range.delete_contents(&mut dom);
    } else {
        let _ = sel.delete_from_document(&mut dom);
    }
    sel.remove_all_ranges();
}

fn fuzz_css_animations(c: &mut ByteCursor<'_>) {
    let prop = c.next_string(24);
    let flags = classify_property_dirty_flags(&prop);
    let _ = (flags.bits(), flags.is_empty(), flags.is_compositor_only(), flags.needs_layout());

    let timing = match c.next_u8() % 7 {
        0 => TimingFunction::Linear,
        1 => TimingFunction::Ease,
        2 => TimingFunction::EaseIn,
        3 => TimingFunction::EaseOut,
        4 => TimingFunction::EaseInOut,
        5 => TimingFunction::CubicBezier(
            c.next_unit_f32(),
            c.next_raw_f32(),
            c.next_unit_f32(),
            c.next_raw_f32(),
        ),
        _ => {
            let pos = match c.next_u8() % 4 {
                0 => StepPosition::JumpStart,
                1 => StepPosition::JumpEnd,
                2 => StepPosition::JumpNone,
                _ => StepPosition::JumpBoth,
            };
            TimingFunction::Steps((c.next_u8() % 16) as u32, pos)
        }
    };
    let _ = timing.sample(c.next_raw_f32());

    let fill = match c.next_u8() % 4 {
        0 => FillMode::None,
        1 => FillMode::Forwards,
        2 => FillMode::Backwards,
        _ => FillMode::Both,
    };
    let dir = match c.next_u8() % 4 {
        0 => PlaybackDirection::Normal,
        1 => PlaybackDirection::Reverse,
        2 => PlaybackDirection::Alternate,
        _ => PlaybackDirection::AlternateReverse,
    };
    let iters = if c.next_bool() {
        IterationCount::Infinite
    } else {
        IterationCount::Finite(c.next_raw_f32())
    };

    let c0 = Rgba::new(c.next_u8(), c.next_u8(), c.next_u8(), c.next_u8());
    let c1 = Rgba::new(c.next_u8(), c.next_u8(), c.next_u8(), c.next_u8());
    let _ = c0.lerp(c1, c.next_raw_f32());

    let t0 = Transform2d::identity();
    let t1 = Transform2d::translate(c.next_raw_f32(), c.next_raw_f32());
    let _ = t0.lerp(t1, c.next_unit_f32()).to_matrix_4x4();

    let track_opacity = KeyframeTrack::new(
        "opacity",
        vec![
            Keyframe::new(0.0, AnimatedValue::Scalar(0.0)).with_timing(timing),
            Keyframe::new(c.next_unit_f32(), AnimatedValue::Scalar(c.next_unit_f32())),
            Keyframe::new(1.0, AnimatedValue::Scalar(1.0)),
        ],
    );
    let _ = track_opacity.evaluate(c.next_raw_f32(), timing);
    let _ = track_opacity.dirty_flags();

    let track_color = KeyframeTrack::new(
        "color",
        vec![
            Keyframe::new(0.0, AnimatedValue::Color(c0)),
            Keyframe::new(1.0, AnimatedValue::Color(c1)),
        ],
    );
    let track_xform = KeyframeTrack::new(
        "transform",
        vec![
            Keyframe::new(0.0, AnimatedValue::Transform(t0)),
            Keyframe::new(1.0, AnimatedValue::Transform(t1)),
        ],
    );

    let mut timeline = AnimationTimeline::new();
    let node: NodeId = 1;
    let aid = timeline.add_animation(
        node,
        "fade",
        vec![track_opacity, track_color, track_xform],
        c.next_u16() as f64,
        (c.next_i16() as f64) * 0.5,
        c.next_u16() as f64,
        iters,
        timing,
        fill,
        dir,
    );
    let tid = timeline.start_transition(
        node,
        "opacity",
        AnimatedValue::Scalar(0.0),
        AnimatedValue::Scalar(1.0),
        0.0,
        0.0,
        (c.next_u16() as f64).max(0.0),
        timing,
    );

    let t_sample = c.next_u16() as f64;
    let sample = timeline.sample(t_sample);
    let _ = sample.get(node, "opacity");
    let _ = sample.dirty_flags_for(node);

    let _ = timeline.pause_animation(aid, t_sample);
    let _ = timeline.sample(t_sample + 100.0);
    let _ = timeline.resume_animation(aid, t_sample + 150.0);
    let _ = timeline.sample(t_sample + 300.0);
    timeline.prune_finished(t_sample + 10_000.0);
    let _ = timeline.cancel(tid);
}

fn fuzz_mv3_extensions(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let text = String::from_utf8_lossy(&raw[..raw.len().min(2048)]);
    let probe = c.next_string(64);
    let _ = is_privileged_scheme(&probe);
    let _ = is_privileged_url(&probe);
    let _ = RunAt::parse(&probe);

    if let Ok(hp) = HostPermission::parse(&probe) {
        let _ = hp.matches_url("https://example.com/path");
        let _ = hp.matches_url("sexos://settings");
        if let Ok(all) = HostPermission::parse("<all_urls>") {
            let _ = hp.is_subsumed_by(&all);
        }
    }

    let mut registry = ExtensionRegistry::new();
    let grant = if c.next_bool() {
        CollarExtensionGrant::standard_http_all()
    } else {
        let allowed = HostPermission::parse("https://example.com/*")
            .into_iter()
            .collect();
        CollarExtensionGrant::least_privilege(allowed)
    };

    if let Ok(manifest) = ExtensionManifest::parse_json(&text) {
        let id = manifest.id.clone();
        let _ = manifest.has_host_permission("https://example.com/page");
        if registry.register(manifest, grant.clone()).is_ok() {
            let _ = registry.set_enabled(&id, c.next_bool());
            let _ = registry.set_enabled(&id, true);
        }
    }
    if let Ok(us_manifest) = ExtensionManifest::parse_userscript(&text, "fuzz.user.js") {
        let _ = registry.register(us_manifest, grant);
    }

    let rtype = match c.next_u8() % 10 {
        0 => DnrResourceType::MainFrame,
        1 => DnrResourceType::SubFrame,
        2 => DnrResourceType::Script,
        3 => DnrResourceType::Stylesheet,
        4 => DnrResourceType::Image,
        5 => DnrResourceType::XmlHttpRequest,
        6 => DnrResourceType::Fetch,
        7 => DnrResourceType::Media,
        8 => DnrResourceType::Font,
        _ => DnrResourceType::Other,
    };
    let req_url = if probe.is_empty() {
        "https://example.com/app.js"
    } else {
        probe.as_str()
    };
    let req = DnrRequest {
        url: req_url,
        resource_type: rtype,
        initiator_origin: Some("https://example.com"),
    };
    let _ = registry.evaluate_request(&req);
    let _ = registry.schedule_content_scripts(req_url, c.next_bool(), RunAt::DocumentIdle);
    let _ = registry.schedule_all_phases(req_url, c.next_bool());
    let _ = (registry.len(), registry.is_empty(), registry.stats());
}

fn fuzz_history_clipboard(c: &mut ByteCursor<'_>) {
    // 1. HistoryStack
    let init_url = if c.next_bool() {
        "https://example.com/start"
    } else {
        "http://localhost:8080/app"
    };
    let max_entries = ((c.next_u8() % 8) as usize).max(1);
    if let Ok(mut hist) = HistoryStack::with_max_entries(init_url, max_entries) {
        hist.set_scroll_restoration(if c.next_bool() {
            ScrollRestoration::Manual
        } else {
            ScrollRestoration::Auto
        });
        let _ = hist.scroll_restoration();

        for _ in 0..((c.next_u8() % 8) as usize + 1) {
            let state = c.next_string(16);
            let title = c.next_string(12);
            let url_s = c.next_string(32);
            let url_opt = if url_s.is_empty() {
                None
            } else {
                Some(url_s.as_str())
            };
            match c.next_u8() % 5 {
                0 => {
                    let _ = hist.push_state(state, title, url_opt);
                }
                1 => {
                    let _ = hist.replace_state(state, title, url_opt);
                }
                2 => {
                    let _ = hist.back();
                }
                3 => {
                    let _ = hist.forward();
                }
                _ => {
                    let delta = (c.next_u8() as i8) as isize;
                    let _ = hist.go(delta);
                }
            }
        }
        let _ = (
            hist.current(),
            hist.current_index(),
            hist.len(),
            hist.is_empty(),
            hist.can_go_back(),
            hist.can_go_forward(),
        );
        let _ = hist.take_popstate_events();
    }

    // 2. UrlSearchParams & percent codec
    let raw_query = c.next_string(64);
    let encoded = percent_encode_form(&raw_query);
    let _ = percent_decode_form(&encoded);
    let _ = percent_decode_form(&raw_query);

    let mut params = UrlSearchParams::parse(&raw_query);
    let k = c.next_string(12);
    let v = c.next_string(12);
    params.append(k.clone(), v.clone());
    params.set(k.clone(), v.clone());
    let _ = params.get(&k);
    let _ = params.get_all(&k);
    let _ = params.has(&k);
    let _ = params.has_value(&k, &v);
    params.sort();
    let _ = params.to_query_string();
    params.delete_value(&k, &v);
    params.delete(&k);
    let _ = (params.entries().len(), params.len(), params.is_empty());
    params.clear();

    // 3. ClipboardApi
    let mut clip = ClipboardApi::with_max_bytes(((c.next_u8() as usize) + 1) * 16);
    clip.set_system_text_privileged(c.next_string(32));
    let _ = clip.system_text_privileged();

    let origin = if c.next_bool() {
        String::from("https://example.com")
    } else {
        c.next_string(32)
    };
    if let Ok(lease) = ClipboardLease::new(
        origin.clone(),
        c.next_bool(),
        c.next_bool(),
        c.next_u16() as u64,
    ) {
        clip.grant_lease(lease);
    }

    let ctx = ClipboardContext {
        origin: origin.clone(),
        document_focused: c.next_bool(),
        user_gesture: c.next_bool(),
        now_ms: c.next_u16() as u64,
    };
    let _ = clip.read_text(&ctx);
    let _ = clip.write_text(&ctx, &c.next_string(48));
    clip.revoke_lease(&origin);
    let _ = clip.read_text(&ctx);
    let _ = clip.stats();
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0] % 7;
    let body = &data[1..];
    let mut c = ByteCursor::new(body);
    match mode {
        0 => fuzz_es2022_compiler(body),
        1 => fuzz_collections_proxy(&mut c),
        2 => fuzz_mutation_range(&mut c, body),
        3 => fuzz_css_animations(&mut c),
        4 => fuzz_mv3_extensions(&mut c, body),
        5 => fuzz_history_clipboard(&mut c),
        _ => {
            fuzz_es2022_compiler(body);
            fuzz_collections_proxy(&mut c);
            fuzz_mutation_range(&mut c, body);
            fuzz_css_animations(&mut c);
            fuzz_mv3_extensions(&mut c, body);
            fuzz_history_clipboard(&mut c);
        }
    }
});
