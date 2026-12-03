// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_html::css_animations::{
    classify_property_dirty_flags, AnimatedValue, AnimationTimeline, FillMode, IterationCount,
    Keyframe, KeyframeTrack, PlaybackDirection, Rgba, StepPosition, TimingFunction, Transform2d,
};
use sex_html::dom::{Dom, Kind, NodeId};
use sex_html::event_dispatch::{
    build_propagation_path, composed_path_for_listener, retarget, DomEvent, EventDispatcher,
    ListenerOptions,
};
use sex_html::mutation_range::{
    compare_points, node_length, BoundaryPoint, DomRange, DomSelection, MutationObserver,
    MutationObserverHub, MutationObserverInit,
};
use sex_html::parse;
use sex_html::shadow_dom::{
    can_style_match, flatten_composed_tree, flatten_composed_tree_detailed,
    is_valid_custom_element_name, is_valid_shadow_host_tag, parse_scoping_selector,
    CustomElementDef, CustomElementsRegistry, ShadowDom, ShadowRootInit, ShadowRootMode,
    SlotAssignmentMode,
};
use sex_js::collections_proxy::{
    same_value_zero, DateTimeParts, DateTimeStyle, IntlDateTimeFormat, IntlNumberFormat, JsMap,
    JsProxy, JsSet, JsWeakMap, ProxyHandler, ProxyTarget, Reflect,
};
use sex_js::es2022_compiler::{
    execute_chunk_with_exceptions, Es2022Compiler, GeneratorState,
};
use sex_js::fast_vm::{FastFunction, FastOp, FastVm, VmConfig, VmValue};
use sex_js::regexp_engine::{RegExp, RegExpFlags};

const MAX_INPUT_LEN: usize = 8192;
const MAX_NFA_INSTS_BOUND: usize = 65_536;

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
        let _ = chunk.find_class("Base");
        let _ = chunk.is_subclass_of("Sub", "Base");

        let args = [VmValue::Int(1), VmValue::Bool(true)];
        let _ = execute_chunk_with_exceptions(&mut vm, &chunk, &args);

        let mut gen = GeneratorState::new(chunk, &args);
        let _ = gen.status();
        let _ = gen.next(&mut vm, VmValue::Int(0));
        let _ = gen.next(&mut vm, VmValue::Undefined);
        let _ = gen.return_val(&mut vm, VmValue::Int(42));
        let _ = gen.throw(&mut vm, VmValue::Int(99));
    }
}

fn fuzz_regexp_engine_zero_redos(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let flags_byte = c.next_u8();
    let pattern = c.next_string(96);
    let haystack = c.next_string(256);
    let replacement = c.next_string(48);

    // 1. Raw flag & constructor fuzzing.
    let _ = RegExpFlags::parse(&pattern[..pattern.len().min(8)]);
    let _ = RegExp::new(&pattern, &replacement[..replacement.len().min(6)]);

    let flags = RegExpFlags {
        ignore_case: (flags_byte & 0x01) != 0,
        multiline: (flags_byte & 0x02) != 0,
        global: (flags_byte & 0x04) != 0,
        dot_all: (flags_byte & 0x08) != 0,
    };

    // 2. Compile arbitrary pattern and verify bounded NFA size + UTF-8 span invariants.
    if let Ok(mut re) = RegExp::with_flags(&pattern, flags) {
        assert!(
            re.instruction_count() <= MAX_NFA_INSTS_BOUND,
            "NFA instruction count must stay bounded"
        );
        let _ = (re.source(), re.flags(), re.group_count());
        let _ = re.is_match(&haystack);

        if let Some(m) = re.find(&haystack) {
            assert!(m.start <= m.end && m.end <= haystack.len());
            assert!(haystack.is_char_boundary(m.start));
            assert!(haystack.is_char_boundary(m.end));
            let _ = m.as_str(&haystack);
            for g in 0..=re.group_count().min(16) {
                let _ = m.group(&haystack, g);
            }
        }

        // Probe find_at on arbitrary (possibly non-char-boundary or OOB) offsets.
        let probe_off = usize::from(c.next_u16()) % (haystack.len() + 4);
        let _ = re.find_at(&haystack, probe_off);

        // Stateful exec loop (bounded to avoid zero-width spin).
        re.last_index = 0;
        for _ in 0..16 {
            let Some(m) = re.exec(&haystack) else {
                break;
            };
            assert!(m.start <= m.end && m.end <= haystack.len());
            let _ = m.as_str(&haystack);
            if flags.global && m.start == m.end {
                if re.last_index < haystack.len() {
                    let step = haystack[re.last_index..]
                        .chars()
                        .next()
                        .map_or(1, char::len_utf8);
                    re.last_index += step;
                } else {
                    break;
                }
            }
        }

        let all = re.find_all(&haystack);
        for m in &all {
            assert!(m.start <= m.end && m.end <= haystack.len());
            let _ = m.as_str(&haystack);
        }

        let _ = re.replace(&haystack, &replacement);
        let _ = re.replace_all(&haystack, &replacement);
    }

    // 3. Adversarial ReDoS verification: PikeVM Thompson NFA must complete in bounded
    //    linear O(N * M) steps with zero catastrophic backtracking.
    let redos_patterns = [
        "^(a+)+b$",
        "(a|aa)+b",
        "([a-zA-Z]+)*$",
        "(a*)*b",
        "((a+)+)+$",
        "(a+){1,8}b",
    ];
    let pat_idx = usize::from(flags_byte >> 4) % redos_patterns.len();
    if let Ok(re) = RegExp::with_flags(redos_patterns[pat_idx], flags) {
        assert!(re.instruction_count() <= MAX_NFA_INSTS_BOUND);
        let mut adversarial = String::with_capacity(160);
        for &b in raw.iter().take(156) {
            adversarial.push(if (b & 0x0F) == 0 { 'b' } else { 'a' });
        }
        adversarial.push('!');
        let _ = re.is_match(&adversarial);
        let _ = re.find(&adversarial);
        let _ = re.find_all(&adversarial);
        let _ = re.replace_all(&adversarial, "[$&:$1]");
    }
}

fn fuzz_collections_proxy(c: &mut ByteCursor<'_>) {
    // 1. JsMap & SameValueZero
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
                let _ = (map.size(), map.is_empty());
            }
        }
    }
    let _ = (map.keys(), map.values(), map.entries());
    let mut count = 0usize;
    map.for_each(|_, _| count += 1);
    assert_eq!(count, map.size());
    map.clear();
    assert!(map.is_empty());

    // 2. JsSet & set algebra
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
    let _ = (set_a.values(), set_a.entries());
    let _ = set_a.delete(next_vm_value(c));
    set_a.clear();

    // 3. JsWeakMap + GC sweep
    let mut wm = JsWeakMap::new();
    let mut vm_gc = FastVm::new();
    let mut alive_ref = vm_gc.alloc_object();
    for _ in 0..((c.next_u8() % 6) as usize + 1) {
        let r = vm_gc.alloc_object();
        wm.set(r, next_vm_value(c));
        let _ = (wm.get(r), wm.has(r));
        alive_ref = r;
    }
    let _ = wm.sweep_dead(|r| r == alive_ref);
    let _ = (wm.len(), wm.is_empty());

    // 4. ProxyTarget + Reflect + revocable JsProxy
    let mut target = ProxyTarget::new()
        .with_callable(Box::new(|args: &[VmValue]| {
            Ok(VmValue::Int(args.len() as i64))
        }))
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
        assert!(revoke.is_revoked() && proxy.is_revoked());
        assert!(proxy.get(&prop_a).is_err());
        assert!(proxy.set(&prop_a, VmValue::Null).is_err());
    }

    // 5. IntlNumberFormat & IntlDateTimeFormat
    let locale = c.next_string(12);
    let curr = c.next_string(6);
    let nf = IntlNumberFormat::new(&locale);
    let _ = nf.format_i64(c.next_i64());
    let _ = nf.format_f64(c.next_raw_f64());
    let _ = IntlNumberFormat::currency(&locale, &curr).format_f64(c.next_raw_f64());
    let _ = IntlNumberFormat::percent(&locale).format_f64(c.next_raw_f64());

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

fn fuzz_fast_vm(c: &mut ByteCursor<'_>, raw: &[u8]) {
    if raw.len() < 4 {
        return;
    }

    let mut cfg = VmConfig::default();
    cfg.fuel_budget = 64 + u64::from(c.next_u8()) * 2;
    cfg.gc_safepoint_interval = 4 + u64::from(c.next_u8() % 32);
    cfg.gc_work_budget = 2 + usize::from(c.next_u8() % 16);
    cfg.gc_major_trigger_objects = 4 + usize::from(c.next_u8() % 24);
    cfg.max_call_depth = 8;
    cfg.auto_drain_microtasks = c.next_bool();

    let mut vm = FastVm::with_config(cfg);

    let key_names = ["x", "y", "z", "a", "b", "proto", "len", "val"];
    let mut keys = Vec::with_capacity(key_names.len());
    for name in key_names {
        keys.push(vm.intern_key(name));
    }

    let dyn_text = c.next_string(32);
    let s0 = vm.intern_str(&dyn_text);
    let s1 = vm.intern_str("kaleidoscope");

    let pat = c.next_string(24);
    let _ = vm.compile_regex(&pat, "");
    let _ = vm.compile_regex("[a-z]+", "i");

    let num_regs = 4 + u16::from(c.next_u8() % 12);
    let ic_count = 1 + usize::from(c.next_u8() % 8);
    let consts = vec![
        VmValue::Undefined,
        VmValue::Null,
        VmValue::Bool(c.next_bool()),
        VmValue::Int(i64::from(c.next_i16())),
        VmValue::Float(c.next_raw_f64()),
        VmValue::Str(s0),
        VmValue::Str(s1),
        VmValue::Func(0),
        VmValue::Func(1),
    ];

    let helper_ops = vec![
        FastOp::NewObject { dst: 1 },
        FastOp::SetPropIc {
            obj: 1,
            key: keys[0],
            val: 0,
            ic: 0,
        },
        FastOp::GetPropIc {
            dst: 2,
            obj: 1,
            key: keys[0],
            ic: 1,
        },
        FastOp::Return { src: 2 },
    ];
    let helper_fn = FastFunction::new("helper", 4, 1, helper_ops, consts.clone(), 2);
    let helper_id = vm.add_function(helper_fn);

    let mut code = Vec::with_capacity(64);
    for _ in 0..48 {
        if c.pos >= c.data.len() {
            break;
        }
        let tag = c.next_u8() % 18;
        let a = c.next_u8();
        let b = c.next_u8();
        let d = c.next_u8();

        let r_dst = u16::from(a) % (num_regs + 2);
        let r_lhs = u16::from(b) % (num_regs + 2);
        let r_rhs = u16::from(d) % (num_regs + 2);
        let key = keys[usize::from(d) % keys.len()];
        let ic = u16::from(b) % (ic_count as u16 + 1);

        let op = match tag {
            0 => FastOp::LoadConst {
                dst: r_dst,
                idx: u16::from(b) % (consts.len() as u16 + 1),
            },
            1 => FastOp::Move {
                dst: r_dst,
                src: r_lhs,
            },
            2 => FastOp::Add {
                dst: r_dst,
                lhs: r_lhs,
                rhs: r_rhs,
            },
            3 => FastOp::Sub {
                dst: r_dst,
                lhs: r_lhs,
                rhs: r_rhs,
            },
            4 => FastOp::Mul {
                dst: r_dst,
                lhs: r_lhs,
                rhs: r_rhs,
            },
            5 => FastOp::LessThan {
                dst: r_dst,
                lhs: r_lhs,
                rhs: r_rhs,
            },
            6 => FastOp::Equal {
                dst: r_dst,
                lhs: r_lhs,
                rhs: r_rhs,
            },
            7 => FastOp::NewObject { dst: r_dst },
            8 => FastOp::GetPropIc {
                dst: r_dst,
                obj: r_lhs,
                key,
                ic,
            },
            9 => FastOp::SetPropIc {
                obj: r_dst,
                key,
                val: r_lhs,
                ic,
            },
            10 => FastOp::Call {
                dst: r_dst,
                func: r_lhs,
                arg_base: r_rhs,
                argc: d % 4,
            },
            11 => FastOp::Jump {
                target: u32::from(a % 64),
            },
            12 => FastOp::JumpIfFalse {
                cond: r_lhs,
                target: u32::from(d % 64),
            },
            13 => FastOp::RegexMatch {
                dst: r_dst,
                regex: u16::from(b % 3),
                input: r_rhs,
            },
            14 => FastOp::NewPromise { dst: r_dst },
            15 => FastOp::ResolvePromise {
                promise: r_dst,
                val: r_lhs,
            },
            16 => FastOp::DrainMicrotasks,
            _ => FastOp::Return { src: r_dst },
        };
        code.push(op);
    }

    let entry_fn = FastFunction::new("entry", num_regs, 2, code, consts, ic_count);
    let entry_id = vm.add_function(entry_fn);

    let root_obj = vm.alloc_object();
    vm.add_root(root_obj);
    let _ = vm.set_property(root_obj, keys[0], VmValue::Int(42));
    let _ = vm.get_property(root_obj, keys[0]);

    let _ = vm.call(entry_id, &[VmValue::Obj(root_obj), VmValue::Int(7)]);
    let _ = vm.call(helper_id, &[VmValue::Str(s0)]);
    let _ = vm.call(99, &[]);
    let _ = vm.gc_step(8, &[root_obj]);
    let _ = vm.drain_microtasks();
    let metrics = vm.metrics();
    let _ = (
        metrics.ic_hit_rate(),
        metrics.ic_hit_rate_bps(),
        vm.gc_stats(),
        vm.intern_stats(),
    );
    vm.remove_root(root_obj);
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

    let mut init = MutationObserverInit::new()
        .with_child_list(c.next_bool())
        .with_attributes(c.next_bool())
        .with_character_data(c.next_bool())
        .with_subtree(c.next_bool())
        .with_attribute_old_value(c.next_bool())
        .with_character_data_old_value(c.next_bool());
    if c.next_bool() {
        init = init.with_attribute_filter(["class", "data-k"]);
    }
    let _ = init.validate();

    let mut obs = MutationObserver::new();
    let _ = obs.observe(container, init);
    let _ = obs.is_observing(container);
    obs.queue_child_list(&dom, container, vec![child_a], Vec::new(), None, None);
    obs.queue_attribute(&dom, child_a, "class", Some("a"));
    obs.queue_character_data(&dom, text_a, Some("old"));
    let _ = (obs.has_pending_records(), obs.pending_count());
    let _ = obs.flush_to(|_| {});
    let _ = obs.take_records();
    obs.disconnect();

    let mut hub = MutationObserverHub::new();
    let oid = hub.register(|_recs| {});
    let valid_init = MutationObserverInit::new()
        .with_child_list(true)
        .with_attributes(true)
        .with_character_data(true)
        .with_subtree(true);
    let _ = hub.observe(oid, container, valid_init);
    hub.set_attribute(&mut dom, child_a, "data-k", &c.next_string(12));
    hub.remove_attribute(&mut dom, child_a, "data-k");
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
    let _ = (
        hub.is_microtask_queued(),
        hub.flush_microtasks(),
        hub.take_records(oid),
        hub.disconnect(oid),
    );

    let nodes = [Dom::ROOT, container, child_a, text_a, child_b, text_b];
    let n0 = nodes[(c.next_u8() as usize) % nodes.len()];
    let n1 = nodes[(c.next_u8() as usize) % nodes.len()];
    let off0 = (c.next_u8() % 16) as usize;
    let off1 = (c.next_u8() % 16) as usize;
    let _ = node_length(&dom, n0);
    let _ = compare_points(
        &dom,
        BoundaryPoint::new(n0, off0),
        BoundaryPoint::new(n1, off1),
    );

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
    let _ = (
        flags.bits(),
        flags.is_empty(),
        flags.is_compositor_only(),
        flags.needs_layout(),
    );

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
        "kaleidoscope-fade",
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

fn fuzz_shadow_dom_and_event_dispatch(c: &mut ByteCursor<'_>, raw: &[u8]) {
    let probe = c.next_string(48);
    let _ = is_valid_shadow_host_tag(&probe);
    let _ = is_valid_custom_element_name(&probe);
    let _ = parse_scoping_selector(&probe);

    let mut dom = if c.next_bool() {
        let html = String::from_utf8_lossy(&raw[..raw.len().min(256)]);
        parse::parse(&html)
    } else {
        Dom::new()
    };

    let body = dom.add(
        Dom::ROOT,
        Kind::Element {
            tag: String::from("div"),
            attrs: vec![(String::from("id"), String::from("root-host"))],
        },
    );
    let host_tags = ["div", "section", "my-widget", "x-card", "article", "span"];
    let host_tag = host_tags[usize::from(c.next_u8()) % host_tags.len()];
    let host = dom.add(
        body,
        Kind::Element {
            tag: String::from(host_tag),
            attrs: vec![
                (String::from("class"), String::from("host")),
                (String::from("data-v"), String::from("1")),
            ],
        },
    );
    let light_a = dom.add(
        host,
        Kind::Element {
            tag: String::from("span"),
            attrs: vec![(String::from("slot"), String::from("header"))],
        },
    );
    let light_b = dom.add(
        host,
        Kind::Element {
            tag: String::from("p"),
            attrs: Vec::new(),
        },
    );
    dom.add_text(light_a, "title");
    dom.add_text(light_b, "body");

    let mut registry = CustomElementsRegistry::new();
    let ce_name = if is_valid_custom_element_name(&probe) {
        probe
    } else {
        String::from("my-widget")
    };
    let mut def = CustomElementDef::new(ce_name.clone())
        .with_observed_attributes(["data-v", "class", "slot"]);
    if c.next_bool() {
        def = def.with_disabled_features(["shadow"]);
    }
    let _ = registry.define(def);
    let _ = registry.define(CustomElementDef::new("x-card").with_observed_attributes(["data-v"]));
    let _ = (registry.get(&ce_name), registry.is_defined(&ce_name));
    let _ = registry.upgrade_tree(&dom, Dom::ROOT);
    let _ = registry.try_upgrade_node(&dom, host);
    registry.notify_connected(&dom, host);
    registry.notify_attribute_changed(&dom, host, "data-v", Some("1"), Some("2"));
    registry.notify_adopted(&dom, host, 0, 1);
    registry.notify_disconnected(&dom, host);
    if c.next_bool() {
        registry.mark_failed(host);
    }
    let _ = (
        registry.state(host),
        registry.pending_reactions().len(),
        registry.drain_reactions(),
    );

    let mut shadows = ShadowDom::new();
    let mode = if c.next_bool() {
        ShadowRootMode::Closed
    } else {
        ShadowRootMode::Open
    };
    let slot_mode = if c.next_bool() {
        SlotAssignmentMode::Manual
    } else {
        SlotAssignmentMode::Named
    };
    let init = ShadowRootInit {
        mode,
        delegates_focus: c.next_bool(),
        slot_assignment: slot_mode,
    };

    let mut shadow_inner: Option<NodeId> = None;
    let mut shadow_slot_named: Option<NodeId> = None;
    if let Ok(sr) = shadows.attach_shadow_with_options(&mut dom, host, init, Some(&registry)) {
        let sr_root = sr.root_node;
        if mode == ShadowRootMode::Closed {
            assert!(shadows.public_shadow_root(host).is_none());
        }
        let wrapper = dom.add(
            sr_root,
            Kind::Element {
                tag: String::from("div"),
                attrs: vec![(String::from("part"), String::from("frame"))],
            },
        );
        let slot_named = dom.add(
            wrapper,
            Kind::Element {
                tag: String::from("slot"),
                attrs: vec![(String::from("name"), String::from("header"))],
            },
        );
        let _slot_default = dom.add(
            wrapper,
            Kind::Element {
                tag: String::from("slot"),
                attrs: Vec::new(),
            },
        );
        let fallback = dom.add(
            slot_named,
            Kind::Element {
                tag: String::from("em"),
                attrs: Vec::new(),
            },
        );
        dom.add_text(fallback, "fallback");

        if c.next_bool() {
            if let Ok(nested) = shadows.attach_shadow(&mut dom, wrapper, ShadowRootMode::Open) {
                let nested_root = nested.root_node;
                let leaf = dom.add(
                    nested_root,
                    Kind::Element {
                        tag: String::from("button"),
                        attrs: Vec::new(),
                    },
                );
                shadow_inner = Some(leaf);
            }
        } else {
            shadow_inner = Some(fallback);
        }
        shadow_slot_named = Some(slot_named);

        if slot_mode == SlotAssignmentMode::Manual {
            shadows.assign_manual_slot(slot_named, vec![light_a, light_b]);
        }
    }

    let _ = (
        shadows.public_shadow_root(host),
        shadows.internal_shadow_root(host),
        shadows.shadow_root_of_node(&dom, light_a),
        shadows.tree_root(&dom, light_a),
        shadows.is_shadow_including_ancestor(&dom, body, light_a),
        shadows.assigned_slot_internal(&dom, light_a),
        shadows.assigned_slot_public(&dom, light_a),
    );
    if let Some(assign) = shadows.compute_slot_assignment(&dom, host) {
        if let Some(slot_id) = shadow_slot_named {
            let _ = assign.assigned_nodes(slot_id);
            let _ = assign.effective_children(&dom, slot_id);
        }
        let _ = assign.slot_for_node(light_a);
    }

    let flat = flatten_composed_tree(&dom, &shadows, Dom::ROOT);
    let _ = flatten_composed_tree_detailed(&dom, &shadows, Dom::ROOT);

    for sel in [":host", ":host(.host)", "::slotted(span)", "::part(frame)", "div"] {
        let parsed = parse_scoping_selector(sel);
        let _ = can_style_match(&dom, &shadows, Dom::ROOT, host, &parsed);
        if let Some(inner) = shadow_inner {
            let _ = can_style_match(&dom, &shadows, Dom::ROOT, inner, &parsed);
        }
    }

    // Event dispatch across light + shadow trees.
    let mut dispatcher = EventDispatcher::new();
    let event_type = match c.next_u8() % 3 {
        0 => "click",
        1 => "input",
        _ => "custom",
    };

    let mut listener_ids = Vec::new();
    for &node in &[Dom::ROOT, body, host, light_a, light_b] {
        let flags = c.next_u8();
        let opts = ListenerOptions {
            capture: (flags & 0x01) != 0,
            once: (flags & 0x02) != 0,
            passive: (flags & 0x04) != 0,
        };
        let stop = (flags & 0x08) != 0;
        let stop_imm = (flags & 0x10) != 0;
        let prevent = (flags & 0x20) != 0;
        let id = dispatcher.add_event_listener(node, event_type, opts, move |ev| {
            let _ = ev.composed_path();
            if prevent {
                ev.prevent_default();
            }
            if stop_imm {
                ev.stop_immediate_propagation();
            } else if stop {
                ev.stop_propagation();
            }
        });
        listener_ids.push(id);
    }

    let dispatch_target = match c.next_u8() % 4 {
        0 => shadow_inner.unwrap_or(light_a),
        1 => light_a,
        2 => host,
        _ => flat.last().copied().unwrap_or(host),
    };

    let bubbles = c.next_bool();
    let cancelable = c.next_bool();
    let composed = c.next_bool();

    let _ = retarget(&dom, &shadows, dispatch_target, body);
    let path = build_propagation_path(&dom, &shadows, dispatch_target, composed);
    let _ = composed_path_for_listener(&dom, &shadows, &path, body);

    let mut ev = DomEvent::new(event_type, bubbles, cancelable, composed);
    let _ = dispatcher.dispatch(&dom, &shadows, dispatch_target, &mut ev);

    if let Some(&first_id) = listener_ids.first() {
        let _ = dispatcher.remove_event_listener(first_id);
    }
    let mut ev2 = DomEvent::new(event_type, !bubbles, cancelable, !composed);
    let _ = dispatcher.dispatch(&dom, &shadows, dispatch_target, &mut ev2);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0] % 8;
    let body = &data[1..];
    let mut c = ByteCursor::new(body);
    match mode {
        0 => fuzz_es2022_compiler(body),
        1 => fuzz_regexp_engine_zero_redos(&mut c, body),
        2 => fuzz_collections_proxy(&mut c),
        3 => fuzz_fast_vm(&mut c, body),
        4 => fuzz_mutation_range(&mut c, body),
        5 => fuzz_css_animations(&mut c),
        6 => fuzz_shadow_dom_and_event_dispatch(&mut c, body),
        _ => {
            fuzz_es2022_compiler(body);
            fuzz_regexp_engine_zero_redos(&mut c, body);
            fuzz_collections_proxy(&mut c);
            fuzz_fast_vm(&mut c, body);
            fuzz_mutation_range(&mut c, body);
            fuzz_css_animations(&mut c);
            fuzz_shadow_dom_and_event_dispatch(&mut c, body);
        }
    }
});
