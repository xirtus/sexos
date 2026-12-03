// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use libfuzzer_sys::fuzz_target;
use sex_html::dom::{Dom, Kind, NodeId};
use sex_html::event_dispatch::{
    build_propagation_path, composed_path_for_listener, retarget, DomEvent, EventDispatcher,
    ListenerOptions,
};
use sex_html::parse;
use sex_html::shadow_dom::{
    can_style_match, flatten_composed_tree, flatten_composed_tree_detailed,
    is_valid_custom_element_name, is_valid_shadow_host_tag, parse_scoping_selector,
    CustomElementDef, CustomElementsRegistry, ShadowDom, ShadowRootInit, ShadowRootMode,
    SlotAssignmentMode,
};
use sex_js::es_modules::{
    parse_module_source, BindingValue, ImportMap, LiveBindingStore, ModuleError, ModuleGraph,
};
use sex_js::fast_vm::{FastFunction, FastOp, FastVm, VmConfig, VmValue};

const MAX_INPUT_LEN: usize = 4096;

#[inline]
fn byte_at(data: &[u8], idx: usize) -> u8 {
    data.get(idx).copied().unwrap_or(0)
}

#[inline]
fn read_u16_le(data: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([byte_at(data, off), byte_at(data, off + 1)])
}

fn fuzz_fast_vm(data: &[u8]) {
    if data.len() < 4 {
        return;
    }

    let fuel_budget = 64 + u64::from(byte_at(data, 0)) * 2;
    let gc_interval = 4 + u64::from(byte_at(data, 1) % 32);
    let gc_work = 2 + usize::from(byte_at(data, 2) % 16);
    let gc_trigger = 4 + usize::from(byte_at(data, 3) % 24);
    let auto_drain = (byte_at(data, 0) & 0x80) != 0;

    let mut cfg = VmConfig::default();
    cfg.fuel_budget = fuel_budget;
    cfg.gc_safepoint_interval = gc_interval;
    cfg.gc_work_budget = gc_work;
    cfg.gc_major_trigger_objects = gc_trigger;
    cfg.max_call_depth = 8;
    cfg.auto_drain_microtasks = auto_drain;

    let mut vm = FastVm::with_config(cfg);

    // Intern a small pool of property keys and dynamic strings.
    let key_names = ["x", "y", "z", "a", "b", "proto", "len", "val"];
    let mut keys = Vec::with_capacity(key_names.len());
    for name in key_names {
        keys.push(vm.intern_key(name));
    }

    let str_slice_len = usize::from(byte_at(data, 4) % 32).min(data.len().saturating_sub(5));
    let dyn_text = String::from_utf8_lossy(&data[5..5 + str_slice_len]);
    let s0 = vm.intern_str(&dyn_text);
    let s1 = vm.intern_str("hello");

    // Compile a couple of bounded regexes (ignore compile failures).
    let pat = String::from_utf8_lossy(&data[..data.len().min(24)]);
    let _ = vm.compile_regex(&pat, "");
    let _ = vm.compile_regex("[a-z]+", "i");

    // Build 2 functions: helper (FuncId 0) and entry (FuncId 1).
    let num_regs = 4 + u16::from(byte_at(data, 1) % 12);
    let ic_count = 1 + usize::from(byte_at(data, 2) % 8);
    let consts = vec![
        VmValue::Undefined,
        VmValue::Null,
        VmValue::Bool((byte_at(data, 0) & 1) != 0),
        VmValue::Int(i64::from(byte_at(data, 1) as i8)),
        VmValue::Int(i64::from(read_u16_le(data, 2) as i16)),
        VmValue::Float(f64::from(byte_at(data, 3) as i8) * 0.5),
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

    let stream = &data[4.min(data.len())..];
    let mut code = Vec::with_capacity(64);
    let mut pos = 0usize;
    while pos < stream.len() && code.len() < 64 {
        let tag = stream[pos] % 18;
        let a = byte_at(stream, pos + 1);
        let b = byte_at(stream, pos + 2);
        let c = byte_at(stream, pos + 3);
        pos += 4;

        let r_dst = u16::from(a) % (num_regs + 2); // intentionally allow occasional OOB reg
        let r_lhs = u16::from(b) % (num_regs + 2);
        let r_rhs = u16::from(c) % (num_regs + 2);
        let key = keys[usize::from(c) % keys.len()];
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
                argc: c % 4,
            },
            11 => FastOp::Jump {
                target: u32::from(a % 72),
            },
            12 => FastOp::JumpIfFalse {
                cond: r_lhs,
                target: u32::from(c % 72),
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

    // Exercise host-side object allocation, roots, properties, and incremental GC.
    let root_obj = vm.alloc_object();
    vm.add_root(root_obj);
    let _ = vm.set_property(root_obj, keys[0], VmValue::Int(42));
    let _ = vm.get_property(root_obj, keys[0]);

    let args = [VmValue::Obj(root_obj), VmValue::Int(7)];
    let _ = vm.call(entry_id, &args);
    let _ = vm.call(helper_id, &[VmValue::Str(s0)]);
    let _ = vm.call(99, &[]); // invalid func id

    let _ = vm.gc_step(gc_work, &[root_obj]);
    let _ = vm.drain_microtasks();
    let metrics = vm.metrics();
    let _ = (metrics.ic_hit_rate(), metrics.ic_hit_rate_bps());
    let _ = (vm.gc_stats(), vm.intern_stats());
    vm.remove_root(root_obj);
}

fn fuzz_es_modules(data: &[u8]) {
    if data.is_empty() {
        return;
    }

    // 1. Direct raw parser fuzzing on arbitrary UTF-8 lossy source.
    let raw_src = String::from_utf8_lossy(data);
    let _ = parse_module_source(&raw_src);

    // 2. ImportMap exact & prefix lookup fuzzing.
    let mut map = ImportMap::new();
    map.insert("pkg", "/vendor/pkg.js");
    map.insert("@app/", "/src/app/");
    let probe = String::from_utf8_lossy(&data[..data.len().min(48)]);
    let _ = map.lookup(&probe);

    // 3. Structured + fuzz-mixed ModuleGraph with cycles, re-exports, and freeze lock.
    let mut graph = ModuleGraph::new();
    let _ = graph.set_import_map(map);
    let _ = graph.add_import_map_entry("lib/", "/lib/");

    let mode = data[0];
    let split = (data.len() / 3).max(1);
    let seg_a = String::from_utf8_lossy(&data[..split.min(data.len())]);
    let seg_b = if split < data.len() {
        String::from_utf8_lossy(&data[split..(split * 2).min(data.len())])
    } else {
        std::borrow::Cow::Borrowed("")
    };
    let seg_c = if split * 2 < data.len() {
        String::from_utf8_lossy(&data[split * 2..])
    } else {
        std::borrow::Cow::Borrowed("")
    };

    if (mode & 0x01) != 0 {
        let _ = graph.add_module("/a.js", seg_a.as_ref());
        let _ = graph.add_module("/b.js", seg_b.as_ref());
        let _ = graph.add_module("/dir/c.js", seg_c.as_ref());
    } else {
        // Construct a valid or semi-valid cyclic/re-export graph modulated by fuzz bytes.
        let src_a = if (mode & 0x02) != 0 {
            "import { b } from './b.js';\nexport const a = 1;\nexport default a;\n"
        } else {
            "import * as ns from './b.js';\nexport { b as reB } from './b.js';\nexport const a = 1;\n"
        };
        let src_b = if (mode & 0x04) != 0 {
            "import { a } from './a.js';\nexport * from '/vendor/pkg.js';\nexport let b = 2;\n"
        } else {
            "import defA from './a.js';\nexport let b = 2;\n"
        };
        let src_pkg = "export const k = 3;\nexport default k;\n";

        let _ = graph.add_module("/a.js", src_a);
        let _ = graph.add_module("/b.js", src_b);
        let _ = graph.add_module("/vendor/pkg.js", src_pkg);
        let _ = graph.add_module("/fuzz.js", seg_c.as_ref());
    }

    let _ = graph.resolve_specifier("/dir/c.js", &probe);
    let _ = graph.link();

    // Exercise LiveBindingStore against any resolved imports.
    let mut store = LiveBindingStore::new();
    for idx in 0..graph.len() {
        let mid = sex_js::es_modules::ModuleId(idx as u32);
        store.declare(mid, "a");
        store.set(mid, "a", BindingValue::Int(idx as i64));
        let _ = store.get(mid, "a");
        if let Some(rec) = graph.module(mid) {
            for binding in rec.resolved_imports.values() {
                let _ = store.read_resolved(binding);
            }
        }
    }

    let _ = graph.link_and_freeze();
    if graph.is_frozen() {
        assert_eq!(
            graph.add_module("/after_freeze.js", "export const x = 1;"),
            Err(ModuleError::GraphFrozen)
        );
    }
}

fn fuzz_shadow_dom_and_events(data: &[u8]) {
    if data.len() < 4 {
        return;
    }

    // 1. Fuzz standalone validation / selector parsers on arbitrary strings.
    let probe = String::from_utf8_lossy(&data[..data.len().min(64)]);
    let _ = is_valid_shadow_host_tag(&probe);
    let _ = is_valid_custom_element_name(&probe);
    let _ = parse_scoping_selector(&probe);

    // 2. Build a bounded DOM from either parsed HTML or programmatic nodes.
    let mut dom = if (data[0] & 0x01) != 0 {
        let html_len = data.len().min(256);
        let html = String::from_utf8_lossy(&data[..html_len]);
        parse::parse(&html)
    } else {
        Dom::new()
    };

    // Ensure a bounded set of host / custom-element / slotted nodes exist.
    let body = dom.add(
        Dom::ROOT,
        Kind::Element {
            tag: String::from("div"),
            attrs: vec![(String::from("id"), String::from("root-host"))],
        },
    );
    let host_tags = ["div", "section", "my-widget", "x-card", "article", "span"];
    let host_tag = host_tags[usize::from(data[1]) % host_tags.len()];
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

    // 3. Exercise CustomElementsRegistry.
    let mut registry = CustomElementsRegistry::new();
    let ce_name = if is_valid_custom_element_name(&probe) {
        probe.into_owned()
    } else {
        String::from("my-widget")
    };
    let mut def = CustomElementDef::new(ce_name.clone())
        .with_observed_attributes(["data-v", "class", "slot"]);
    if (data[0] & 0x02) != 0 {
        def = def.with_disabled_features(["shadow"]);
    }
    let _ = registry.define(def);
    let _ = registry.define(CustomElementDef::new("x-card").with_observed_attributes(["data-v"]));
    let _ = registry.get(&ce_name);
    let _ = registry.is_defined(&ce_name);
    let _ = registry.upgrade_tree(&dom, Dom::ROOT);
    let _ = registry.try_upgrade_node(&dom, host);
    registry.notify_connected(&dom, host);
    registry.notify_attribute_changed(&dom, host, "data-v", Some("1"), Some("2"));
    registry.notify_adopted(&dom, host, 0, 1);
    registry.notify_disconnected(&dom, host);
    if (data[0] & 0x04) != 0 {
        registry.mark_failed(host);
    }
    let _ = registry.state(host);
    let _ = registry.pending_reactions();
    let _ = registry.drain_reactions();

    // 4. Exercise ShadowDom attachment, slot assignment, tree flattening, and style scoping.
    let mut shadows = ShadowDom::new();
    let mode = if (data[0] & 0x08) != 0 {
        ShadowRootMode::Closed
    } else {
        ShadowRootMode::Open
    };
    let slot_mode = if (data[0] & 0x10) != 0 {
        SlotAssignmentMode::Manual
    } else {
        SlotAssignmentMode::Named
    };
    let init = ShadowRootInit {
        mode,
        delegates_focus: (data[0] & 0x20) != 0,
        slot_assignment: slot_mode,
    };

    let mut shadow_inner: Option<NodeId> = None;
    let mut shadow_slot_named: Option<NodeId> = None;
    if let Ok(sr) = shadows.attach_shadow_with_options(&mut dom, host, init, Some(&registry)) {
        let sr_root = sr.root_node;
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

        // Nested shadow root inside wrapper if fuzz bit set.
        if (data[0] & 0x40) != 0 {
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

    let _ = shadows.public_shadow_root(host);
    let _ = shadows.internal_shadow_root(host);
    let _ = shadows.shadow_root_of_node(&dom, light_a);
    let _ = shadows.tree_root(&dom, light_a);
    let _ = shadows.is_shadow_including_ancestor(&dom, body, light_a);
    let _ = shadows.assigned_slot_internal(&dom, light_a);
    let _ = shadows.assigned_slot_public(&dom, light_a);
    if let Some(assign) = shadows.compute_slot_assignment(&dom, host) {
        if let Some(slot_id) = shadow_slot_named {
            let _ = assign.assigned_nodes(slot_id);
            let _ = assign.effective_children(&dom, slot_id);
        }
        let _ = assign.slot_for_node(light_a);
    }

    let flat = flatten_composed_tree(&dom, &shadows, Dom::ROOT);
    let _ = flatten_composed_tree_detailed(&dom, &shadows, Dom::ROOT);

    // Style scoping checks.
    for sel in [":host", ":host(.host)", "::slotted(span)", "::part(frame)", "div"] {
        let parsed = parse_scoping_selector(sel);
        let _ = can_style_match(&dom, &shadows, Dom::ROOT, host, &parsed);
        if let Some(inner) = shadow_inner {
            let _ = can_style_match(&dom, &shadows, Dom::ROOT, inner, &parsed);
        }
    }

    // 5. Exercise EventDispatcher (capture/target/bubble + shadow retargeting).
    let mut dispatcher = EventDispatcher::new();
    let event_type = match data[2] % 3 {
        0 => "click",
        1 => "input",
        _ => "custom",
    };

    let mut listener_ids = Vec::new();
    let candidates = [Dom::ROOT, body, host, light_a, light_b];
    for (i, &node) in candidates.iter().enumerate() {
        let flags = byte_at(data, 3 + i);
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

    let dispatch_target = match data[3] % 4 {
        0 => shadow_inner.unwrap_or(light_a),
        1 => light_a,
        2 => host,
        _ => flat.last().copied().unwrap_or(host),
    };

    let bubbles = (data[2] & 0x08) != 0;
    let cancelable = (data[2] & 0x10) != 0;
    let composed = (data[2] & 0x20) != 0;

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

    let mode = data[0] & 0x03;
    let body = &data[1..];
    match mode {
        0 => fuzz_fast_vm(body),
        1 => fuzz_es_modules(body),
        2 => fuzz_shadow_dom_and_events(body),
        _ => {
            fuzz_fast_vm(body);
            fuzz_es_modules(body);
            fuzz_shadow_dom_and_events(body);
        }
    }
});
