// SPDX-License-Identifier: GPL-3.0-only
//! Hand-written JavaScript conformance cases for `sex-js`, modelled on WPT / Test262
//! (not the upstream suites; no pass-rate figure is claimed).
//!
//! Exercises `sex-js`'s public engine subsystems across modern web framework
//! workloads (React/Next.js, Vue/MobX, Three.js/WebGL, IndexedDB, ES Modules,
//! Promise/A+, Collections/Proxy/Intl, and ReDoS-free Thompson NFA RegExp).

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use sex_js::shape_ic::fnv1a_64;
use sex_js::typed_array_fast::{
    f32_lerp_batch, f32_to_u8_clamped, mat4_mul_f32, mat4_transform_vec3_batch,
    pack_interleaved_vbo, to_uint8_clamp, u16_to_u32_indices, vec3_normalize_batch,
};
use sex_js::{
    execute_chunk_with_exceptions, same_value_zero, AsyncPoll, AsyncTaskRunner, BindingValue,
    DateTimeParts, DateTimeStyle, Es2022Compiler, ExecOutcome, FastVm, GcConfig, GenGcHeap,
    Generation, GeneratorResult, GeneratorState, GeneratorStatus, IdbEngine, IdbError, IdbKey,
    IdbRecord, ImportMap, IndexSpec, IntlDateTimeFormat, IntlNumberFormat, JsMap, JsProxy, JsSet,
    JsWeakMap, KeyRange, MajorPhase, ModuleError, ModuleGraph, ObjectStoreOptions, Promise,
    PromiseRuntime, PromiseState, PromiseValue, PropertyIc, ProxyError, ProxyHandler, ProxyTarget,
    ReactionResult, Reflect, RegExp, SettledStatus, ShapeTable, SlotObject, StringInterner,
    TransactionMode, TypedArrayError, TypedSlice, TypedSliceMut, VmValue,
};

// ============================================================================
// 1. React / Next.js Patterns: ES2022 Compiler, FastVm, ShapeIc,
//    StringInterner, and GenerationalGc
// ============================================================================

#[test]
fn test262_es2022_react_props_destructuring_spread_and_closures() {
    let mut vm = FastVm::new();
    let mut compiler = Es2022Compiler::new();

    // React/Next.js props merging + array spread/rest destructuring.
    let props_src = r#"
        const defaultProps = { padding: 8, margin: 4, elevation: 2 };
        const userProps = { ...defaultProps, elevation: 6, width: 120 };
        const { padding, margin: m, theme = 10, ...restProps } = userProps;

        const baseItems = [10, 20];
        const nextItems = [...baseItems, 30, 40, 50];
        const [first, , third, ...tail] = nextItems;

        return padding + m + theme + restProps.elevation + restProps.width
             + first + third + tail[0] + tail[1] + tail.length;
    "#;
    let props_chunk = compiler
        .compile(props_src, &mut vm)
        .expect("compile ES2022 props/spread/rest");
    let props_fid = props_chunk.register_on_vm(&mut vm);
    let props_val = vm.call(props_fid, &[]).expect("execute props on FastVm");
    // 8 + 4 + 10 + 6 + 120 + 10 + 30 + 40 + 50 + 2 = 280
    assert_eq!(props_val, VmValue::Int(280));

    // Nested closure upvalue capture (React selector / memoized hook factory).
    let hook_src = r#"
        function createSelector(multiplier) {
            const bias = 7;
            function bindSlice(sliceOffset) {
                function select(input) {
                    return (input + sliceOffset) * multiplier + bias;
                }
                return select;
            }
            return bindSlice;
        }
    "#;
    let hook_prog = compiler
        .compile(hook_src, &mut vm)
        .expect("compile nested closure");
    let outer = &hook_prog.nested_chunks[0];
    let middle = &outer.nested_chunks[0];
    let inner = &middle.nested_chunks[0];
    assert_eq!(inner.name, "select");
    assert_eq!(inner.upvalues.len(), 3);

    // Invoke `select(10)` with captured upvalues (sliceOffset=5, multiplier=3, bias=7).
    let upvals: Vec<VmValue> = inner
        .upvalues
        .iter()
        .map(|u| match u.name.as_str() {
            "multiplier" => VmValue::Int(3),
            "bias" => VmValue::Int(7),
            "sliceOffset" => VmValue::Int(5),
            other => panic!("unexpected upvalue {other}"),
        })
        .collect();
    let selected = inner
        .call_closure(&mut vm, &[VmValue::Int(10)], &upvals)
        .expect("call selector closure");
    // (10 + 5) * 3 + 7 = 52
    assert_eq!(selected, VmValue::Int(52));
}

#[test]
fn test262_es2022_class_inheritance_exceptions_and_generators() {
    let mut vm = FastVm::new();
    let mut compiler = Es2022Compiler::new();

    // 1. Class inheritance, super constructor, super method, and static method.
    let class_src = r#"
        class Component {
            constructor(tag) {
                this.tag = tag;
            }
            render() {
                return "<" + this.tag + ">";
            }
            static framework() {
                return "sex-react";
            }
        }
        class Button extends Component {
            constructor(tag, label) {
                super(tag);
                this.label = label;
            }
            render() {
                return super.render() + this.label;
            }
        }
    "#;
    let class_prog = compiler
        .compile(class_src, &mut vm)
        .expect("compile class hierarchy");
    assert!(class_prog.is_subclass_of("Button", "Component"));
    assert!(!class_prog.is_subclass_of("Component", "Button"));

    let tag = vm.intern_str("button");
    let label = vm.intern_str("Submit");
    let btn = class_prog
        .instantiate_class(&mut vm, "Button", &[VmValue::Str(tag), VmValue::Str(label)])
        .expect("instantiate Button");
    let rendered = class_prog
        .invoke_method(&mut vm, btn, "Button", "render", &[])
        .expect("Button.render()");
    assert_eq!(
        vm.resolve_str(rendered.as_str().expect("string result")),
        Some("<button>Submit")
    );
    let fw = class_prog
        .invoke_static_method(&mut vm, "Button", "framework", &[])
        .expect("Button.framework()");
    assert_eq!(
        vm.resolve_str(fw.as_str().expect("static string")),
        Some("sex-react")
    );

    // 2. try / catch / finally exception unwinding (React ErrorBoundary pattern).
    let boundary_src = r#"
        let state = 1;
        try {
            state = state + 9;
            throw 500;
            state = 9999;
        } catch (err) {
            state = state + err;
        } finally {
            state = state + 2;
        }
        return state;
    "#;
    let boundary_chunk = compiler
        .compile(boundary_src, &mut vm)
        .expect("compile try/catch/finally");
    let outcome = execute_chunk_with_exceptions(&mut vm, &boundary_chunk, &[])
        .expect("execute error boundary");
    assert_eq!(outcome, ExecOutcome::Returned(VmValue::Int(512)));

    // 3. Generator state machine (yield, next(val), return_val).
    let gen_src = r#"
        function* hydrationSteps(seed) {
            const step1 = yield seed;
            const step2 = yield seed + step1;
            return step2 * 10;
        }
    "#;
    let gen_prog = compiler
        .compile(gen_src, &mut vm)
        .expect("compile generator");
    let gen_chunk = gen_prog.nested_chunks[0].clone();
    assert!(gen_chunk.is_generator);

    let mut gen = GeneratorState::new(gen_chunk.clone(), &[VmValue::Int(4)]);
    assert_eq!(gen.status(), GeneratorStatus::SuspendedStart);
    assert_eq!(
        gen.next(&mut vm, VmValue::Undefined).unwrap(),
        GeneratorResult {
            value: VmValue::Int(4),
            done: false
        }
    );
    assert_eq!(gen.status(), GeneratorStatus::SuspendedYield);
    assert_eq!(
        gen.next(&mut vm, VmValue::Int(6)).unwrap(),
        GeneratorResult {
            value: VmValue::Int(10),
            done: false
        }
    );
    assert_eq!(
        gen.next(&mut vm, VmValue::Int(3)).unwrap(),
        GeneratorResult {
            value: VmValue::Int(30),
            done: true
        }
    );
    assert_eq!(gen.status(), GeneratorStatus::Completed);

    // Early termination with return_val().
    let mut gen2 = GeneratorState::new(gen_chunk, &[VmValue::Int(1)]);
    let _ = gen2.next(&mut vm, VmValue::Undefined).unwrap();
    let early = gen2.return_val(&mut vm, VmValue::Int(99)).unwrap();
    assert_eq!(
        early,
        GeneratorResult {
            value: VmValue::Int(99),
            done: true
        }
    );
    assert_eq!(gen2.status(), GeneratorStatus::Completed);
}

#[test]
fn test262_shape_ic_polymorphic_and_megamorphic_vdom_lookups() {
    let mut shapes = ShapeTable::new();
    let k_type = fnv1a_64(b"type");
    let k_key = fnv1a_64(b"key");
    let k_props = fnv1a_64(b"props");
    let k_class = fnv1a_64(b"className");
    let k_href = fnv1a_64(b"href");
    let k_src = fnv1a_64(b"src");
    let k_alt = fnv1a_64(b"alt");

    // Create 5 distinct VDOM fiber shapes sharing the `type` property at different slots.
    let mut f1: SlotObject<i64> = SlotObject::new();
    f1.set_property(&mut shapes, k_type, 101);
    f1.set_property(&mut shapes, k_props, 1);

    let mut f2: SlotObject<i64> = SlotObject::new();
    f2.set_property(&mut shapes, k_key, 2);
    f2.set_property(&mut shapes, k_type, 202);

    let mut f3: SlotObject<i64> = SlotObject::new();
    f3.set_property(&mut shapes, k_class, 3);
    f3.set_property(&mut shapes, k_key, 33);
    f3.set_property(&mut shapes, k_type, 303);

    let mut f4: SlotObject<i64> = SlotObject::new();
    f4.set_property(&mut shapes, k_href, 4);
    f4.set_property(&mut shapes, k_type, 404);

    let mut f5: SlotObject<i64> = SlotObject::new();
    f5.set_property(&mut shapes, k_src, 5);
    f5.set_property(&mut shapes, k_alt, 55);
    f5.set_property(&mut shapes, k_type, 505);

    let mut ic = PropertyIc::new();
    assert!(ic.is_uninitialized());

    // 1st shape -> Monomorphic
    assert_eq!(f1.get_cached(&mut ic, &shapes, k_type), Some(&101));
    assert!(ic.is_monomorphic());

    // 2nd, 3rd, 4th shapes -> Polymorphic (up to POLY_IC_CAP = 4)
    assert_eq!(f2.get_cached(&mut ic, &shapes, k_type), Some(&202));
    assert!(ic.is_polymorphic());
    assert_eq!(f3.get_cached(&mut ic, &shapes, k_type), Some(&303));
    assert_eq!(f4.get_cached(&mut ic, &shapes, k_type), Some(&404));
    assert!(ic.is_polymorphic());

    // Fast path hits for all 4 cached shapes.
    assert!(ic.lookup_fast(f1.shape()).is_some());
    assert!(ic.lookup_fast(f2.shape()).is_some());
    assert!(ic.lookup_fast(f3.shape()).is_some());
    assert!(ic.lookup_fast(f4.shape()).is_some());

    // 5th distinct shape -> transitions to Megamorphic, still resolves accurately.
    assert_eq!(f5.get_cached(&mut ic, &shapes, k_type), Some(&505));
    assert!(ic.is_megamorphic());
    assert_eq!(f1.get_cached(&mut ic, &shapes, k_type), Some(&101));
    assert_eq!(f3.get_cached(&mut ic, &shapes, k_type), Some(&303));
}

#[test]
fn test262_string_interner_dedup_pinning_and_sweep_gc() {
    let mut interner = StringInterner::with_capacity(64);

    // Pin common React/DOM keywords so GC sweeps never reclaim them.
    let s_div = interner.intern_pinned("div");
    let s_class = interner.intern_pinned("className");
    let s_click = interner.intern_pinned("onClick");
    assert!(interner.is_pinned(s_div));
    assert_eq!(interner.pinned_len(), 3);

    // Repeated JSX prop names deduplicate to identical InternedStr handles.
    for _ in 0..50 {
        assert_eq!(interner.intern("div"), s_div);
        assert_eq!(interner.intern("className"), s_class);
        assert_eq!(interner.intern("onClick"), s_click);
    }
    let stats_after_dedup = interner.stats();
    assert!(stats_after_dedup.dedup_hits >= 150);
    assert!(stats_after_dedup.bytes_saved > 0);
    assert!(stats_after_dedup.dedup_hit_rate_bps() > 9000);

    // Allocate transient dynamic strings, mark only one, then sweep.
    let keep = interner.intern("user-session-active");
    let drop_a = interner.intern("ephemeral-toast-1");
    let drop_b = interner.intern("ephemeral-toast-2");
    assert_eq!(interner.dynamic_len(), 3);

    interner.clear_marks();
    assert!(interner.mark(keep));
    let swept = interner.sweep_unmarked();
    assert_eq!(swept, 2);

    // Pinned + marked dynamic strings survive; unmarked dynamic strings are gone.
    assert_eq!(interner.resolve(s_div), Some("div"));
    assert_eq!(interner.resolve(keep), Some("user-session-active"));
    assert_eq!(interner.lookup("ephemeral-toast-1"), None);
    assert_eq!(interner.lookup("ephemeral-toast-2"), None);
    let _ = (drop_a, drop_b);

    // LRU eviction bounds dynamic table size while preserving pinned entries.
    for i in 0..10 {
        interner.intern(&format!("route-/page/{i}"));
    }
    let evicted = interner.evict_lru(4);
    assert!(evicted >= 6);
    assert!(interner.dynamic_len() <= 4);
    assert_eq!(interner.pinned_len(), 3);
}

#[test]
fn test262_generational_gc_nursery_promotion_and_write_barrier() {
    let config = GcConfig {
        nursery_capacity_bytes: 8 * 1024,
        tenure_threshold: 2,
        large_object_threshold: 4 * 1024,
    };
    let mut heap = GenGcHeap::with_config(config);

    // Allocate a rooted long-lived React store node and short-lived virtual nodes.
    let store = heap.alloc(b"app-store");
    heap.add_root(store);
    assert_eq!(heap.generation(store), Some(Generation::Nursery));

    let ephemeral_1 = heap.alloc(b"temp-vnode-1");
    let ephemeral_2 = heap.alloc(b"temp-vnode-2");

    // 1st minor GC: ephemeral nodes reclaimed, rooted store survives (age 1).
    heap.minor_gc();
    assert!(heap.is_alive(store));
    assert!(!heap.is_alive(ephemeral_1));
    assert!(!heap.is_alive(ephemeral_2));

    // 2nd minor GC: store reaches tenure_threshold=2 and promotes to Tenured.
    heap.minor_gc();
    assert!(heap.is_alive(store));
    assert_eq!(heap.generation(store), Some(Generation::Tenured));
    assert!(heap.stats().objects_promoted >= 1);

    // Old-to-young write barrier: tenured `store` gains a reference to a brand-new
    // nursery child `fresh_state` without `fresh_state` being a direct root.
    let fresh_state = heap.alloc(b"next-render-state");
    assert_eq!(heap.generation(fresh_state), Some(Generation::Nursery));
    assert!(heap.add_edge(store, fresh_state));
    assert!(heap.stats().write_barriers_triggered >= 1);

    // Minor GC must scan the remembered set and keep `fresh_state` alive!
    heap.minor_gc();
    assert!(heap.is_alive(fresh_state));
    assert!(heap.stats().remembered_set_scans >= 1);

    // Incremental major GC: remove edge & verify white unreachable object is swept.
    let orphan_tenured = heap.alloc_sized(1, 5 * 1024); // > large_object_threshold -> tenured directly
    assert_eq!(heap.generation(orphan_tenured), Some(Generation::Tenured));

    heap.start_major_gc();
    assert_eq!(heap.major_phase(), MajorPhase::Marking);
    let mut steps = 0;
    while !heap.step_major_gc(4) {
        steps += 1;
        assert!(steps < 10_000, "incremental major GC must converge");
    }
    assert_eq!(heap.major_phase(), MajorPhase::Idle);
    assert!(heap.is_alive(store));
    assert!(heap.is_alive(fresh_state));
    assert!(!heap.is_alive(orphan_tenured));
}

// ============================================================================
// 2. Async / Promise Patterns: Chaining, FIFO Microtasks, Combinators,
//    Rejection Propagation, and AsyncTaskRunner
// ============================================================================

#[test]
fn wpt_promise_chaining_microtask_fifo_and_adoption() {
    let mut rt = PromiseRuntime::new();
    let trace: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));

    // Enqueue explicit FIFO microtasks interleaved with Promise.then reactions.
    let t1 = Rc::clone(&trace);
    rt.enqueue_microtask(move |_| t1.borrow_mut().push("micro-1"));

    let p0 = Promise::resolve(&mut rt, PromiseValue::Int(10));
    let t2 = Rc::clone(&trace);
    let p1 = rt.then(
        p0,
        Some(Box::new(move |rt, v| {
            t2.borrow_mut().push("then-1");
            let n = match v {
                PromiseValue::Int(x) => x,
                _ => 0,
            };
            // Return an adopted inner promise (Promise/A+ 2.3.2).
            let inner = Promise::resolve(rt, PromiseValue::Int(n * 2));
            ReactionResult::Promise(inner)
        })),
        None,
    );

    let t3 = Rc::clone(&trace);
    rt.enqueue_microtask(move |_| t3.borrow_mut().push("micro-2"));

    let t4 = Rc::clone(&trace);
    let p2 = rt.then(
        p1,
        Some(Box::new(move |_, v| {
            t4.borrow_mut().push("then-2");
            match v {
                PromiseValue::Int(x) => ReactionResult::Value(PromiseValue::Int(x + 5)),
                _ => ReactionResult::Throw(PromiseValue::error("expected int")),
            }
        })),
        None,
    );

    let t5 = Rc::clone(&trace);
    let p3 = rt.finally(
        p2,
        Box::new(move |_| {
            t5.borrow_mut().push("finally");
            ReactionResult::Value(PromiseValue::String(String::from("ignored")))
        }),
    );

    let drained = rt.drain_microtasks();
    assert!(drained >= 4);
    assert!(rt.microtasks().is_empty());

    // `.finally` preserves the upstream fulfillment value (10 * 2 + 5 = 25).
    assert_eq!(
        rt.state(p3),
        Some(&PromiseState::Fulfilled(PromiseValue::Int(25)))
    );

    // Verify strict FIFO ordering of the initial microtask wave.
    let log = trace.borrow();
    assert_eq!(
        &log[..3],
        &["micro-1", "then-1", "micro-2"],
        "microtasks must drain in strict FIFO order"
    );
    assert_eq!(log[3], "then-2");
    assert_eq!(log[4], "finally");
}

#[test]
fn wpt_promise_all_race_all_settled_and_rejection_propagation() {
    let mut rt = PromiseRuntime::new();

    // 1. Promise.all preserves input order even when fulfilled out-of-order.
    let a = rt.create_pending();
    let b = rt.create_pending();
    let c = rt.create_pending();
    let all_ok = Promise::all(&mut rt, &[a, b, c]);

    rt.fulfill(c, PromiseValue::Int(3));
    rt.fulfill(a, PromiseValue::Int(1));
    rt.fulfill(b, PromiseValue::Int(2));
    rt.drain_microtasks();

    assert_eq!(
        rt.state(all_ok),
        Some(&PromiseState::Fulfilled(PromiseValue::Array(vec![
            PromiseValue::Int(1),
            PromiseValue::Int(2),
            PromiseValue::Int(3),
        ])))
    );

    // 2. Promise.all short-circuits on first rejection & propagates to .catch.
    let d = rt.create_pending();
    let e = rt.create_pending();
    let all_fail = Promise::all(&mut rt, &[d, e]);
    let recovered = rt.catch(
        all_fail,
        Box::new(|_, reason| match reason {
            PromiseValue::Error(msg) => {
                ReactionResult::Value(PromiseValue::string(format!("caught:{msg}")))
            }
            _ => ReactionResult::Throw(PromiseValue::error("unexpected")),
        }),
    );
    rt.reject(e, PromiseValue::error("network-timeout"));
    rt.fulfill(d, PromiseValue::Int(99));
    rt.drain_microtasks();

    assert_eq!(
        rt.state(recovered),
        Some(&PromiseState::Fulfilled(PromiseValue::string(
            "caught:network-timeout"
        )))
    );

    // 3. Promise.race settles with the first settled promise.
    let slow = rt.create_pending();
    let fast = rt.create_pending();
    let raced = Promise::race(&mut rt, &[slow, fast]);
    rt.fulfill(fast, PromiseValue::string("fast-winner"));
    rt.fulfill(slow, PromiseValue::string("slow-loser"));
    rt.drain_microtasks();
    assert_eq!(
        rt.state(raced),
        Some(&PromiseState::Fulfilled(PromiseValue::string(
            "fast-winner"
        )))
    );

    // 4. Promise.allSettled collects both fulfilled and rejected outcomes.
    let ok_p = Promise::resolve(&mut rt, PromiseValue::Int(42));
    let err_p = Promise::reject(&mut rt, PromiseValue::error("bad-request"));
    let settled = Promise::all_settled(&mut rt, &[ok_p, err_p]);
    rt.drain_microtasks();
    assert_eq!(
        rt.state(settled),
        Some(&PromiseState::Fulfilled(PromiseValue::Array(vec![
            PromiseValue::Settled {
                status: SettledStatus::Fulfilled,
                value: Box::new(PromiseValue::Int(42)),
            },
            PromiseValue::Settled {
                status: SettledStatus::Rejected,
                value: Box::new(PromiseValue::error("bad-request")),
            },
        ])))
    );

    // 5. Unhandled rejection detection and late-handling transition.
    let unhandled = Promise::reject(&mut rt, PromiseValue::error("boom"));
    rt.drain_microtasks();
    assert!(rt.unhandled_rejections().contains(&unhandled));
    let _late_catch = rt.catch(
        unhandled,
        Box::new(|_, _| ReactionResult::Value(PromiseValue::Bool(true))),
    );
    rt.drain_microtasks();
    assert!(rt.handled_after_rejection().contains(&unhandled));
}

#[test]
fn wpt_async_task_runner_multi_step_await_pipeline() {
    let mut rt = PromiseRuntime::new();
    let fetch_user = rt.create_pending();
    let fetch_posts = rt.create_pending();

    // Models:
    // async function loadDashboard() {
    //     const userId = await fetchUser;
    //     const postCount = await fetchPosts;
    //     return userId * 100 + postCount;
    // }
    let user_id_slot = Rc::new(RefCell::new(0i64));
    let uid_ref = Rc::clone(&user_id_slot);
    let task_promise = AsyncTaskRunner::spawn(&mut rt, move |_rt, state, input| match state {
        0 => AsyncPoll::Await {
            promise: fetch_user,
            next_state: 1,
        },
        1 => {
            let uid = match input {
                Ok(PromiseValue::Int(n)) => n,
                _ => return AsyncPoll::Throw(PromiseValue::error("user fetch failed")),
            };
            *uid_ref.borrow_mut() = uid;
            AsyncPoll::Await {
                promise: fetch_posts,
                next_state: 2,
            }
        }
        2 => match input {
            Ok(PromiseValue::Int(posts)) => {
                let uid = *uid_ref.borrow();
                AsyncPoll::Return(PromiseValue::Int(uid * 100 + posts))
            }
            Err(e) => AsyncPoll::Throw(e),
            _ => AsyncPoll::Throw(PromiseValue::error("posts fetch failed")),
        },
        _ => unreachable!(),
    });

    assert!(rt.state(task_promise).unwrap().is_pending());
    rt.fulfill(fetch_user, PromiseValue::Int(7));
    rt.drain_microtasks();
    assert!(rt.state(task_promise).unwrap().is_pending());

    rt.fulfill(fetch_posts, PromiseValue::Int(14));
    rt.drain_microtasks();
    assert_eq!(
        rt.state(task_promise),
        Some(&PromiseState::Fulfilled(PromiseValue::Int(714)))
    );
}

// ============================================================================
// 3. Collections, WeakMap, Proxy/Reflect, and Intl Patterns
// ============================================================================

#[test]
fn test262_map_set_insertion_order_same_value_zero_and_set_ops() {
    // SameValueZero semantics (ECMA-262 7.2.11): NaN === NaN, -0.0 === +0.0.
    assert!(same_value_zero(
        VmValue::Float(f64::NAN),
        VmValue::Float(f64::NAN)
    ));
    assert!(same_value_zero(VmValue::Float(-0.0), VmValue::Float(0.0)));
    assert!(same_value_zero(VmValue::Int(0), VmValue::Float(-0.0)));

    // JsMap preserves insertion order; overwriting keeps position; delete+reinsert moves to end.
    let mut map = JsMap::new();
    map.set(VmValue::Int(1), VmValue::Int(100))
        .set(VmValue::Float(f64::NAN), VmValue::Int(200))
        .set(VmValue::Float(-0.0), VmValue::Int(300));

    // Overwrite NaN and +0.0 using SameValueZero equivalence.
    map.set(VmValue::Float(f64::NAN), VmValue::Int(222));
    map.set(VmValue::Float(0.0), VmValue::Int(333));
    assert_eq!(map.size(), 3);
    assert_eq!(map.get(VmValue::Float(f64::NAN)), Some(VmValue::Int(222)));
    assert_eq!(map.get(VmValue::Int(0)), Some(VmValue::Int(333)));

    // Delete key 1 and reinsert -> moves to end.
    assert!(map.delete(VmValue::Int(1)));
    map.set(VmValue::Int(1), VmValue::Int(999));
    let vals = map.values();
    assert_eq!(
        vals,
        vec![VmValue::Int(222), VmValue::Int(333), VmValue::Int(999)]
    );

    // JsSet insertion order + ES2025 set algebra (union, intersection, difference).
    let mut s1 = JsSet::new();
    s1.add(VmValue::Int(1))
        .add(VmValue::Int(2))
        .add(VmValue::Int(3));
    let mut s2 = JsSet::new();
    s2.add(VmValue::Int(2))
        .add(VmValue::Int(3))
        .add(VmValue::Int(4));

    assert_eq!(
        s1.union(&s2).values(),
        vec![
            VmValue::Int(1),
            VmValue::Int(2),
            VmValue::Int(3),
            VmValue::Int(4)
        ]
    );
    assert_eq!(
        s1.intersection(&s2).values(),
        vec![VmValue::Int(2), VmValue::Int(3)]
    );
    assert_eq!(s1.difference(&s2).values(), vec![VmValue::Int(1)]);
}

#[test]
fn test262_weakmap_gc_ephemeron_reclamation() {
    let mut heap = GenGcHeap::new();
    let mut weak = JsWeakMap::new();

    let live_fiber = heap.alloc(b"mounted-component");
    let dead_fiber = heap.alloc(b"unmounted-component");
    heap.add_root(live_fiber);

    weak.set(live_fiber, VmValue::Int(10))
        .set(dead_fiber, VmValue::Int(20));
    assert_eq!(weak.len(), 2);
    assert!(weak.has(live_fiber));
    assert!(weak.has(dead_fiber));

    // Minor GC reclaims unrooted `dead_fiber`; WeakMap ephemeron sweep drops its entry.
    heap.minor_gc();
    let reclaimed = weak.sweep_with_heap(&heap);
    assert_eq!(reclaimed, 1);
    assert_eq!(weak.len(), 1);
    assert_eq!(weak.get(live_fiber), Some(VmValue::Int(10)));
    assert_eq!(weak.get(dead_fiber), None);
}

#[test]
fn test262_proxy_traps_reflect_and_revocable_invariants() {
    let reads = Rc::new(RefCell::new(Vec::<String>::new()));
    let writes = Rc::new(RefCell::new(Vec::<(String, i64)>::new()));

    let mut target = ProxyTarget::new().with_callable(|args: &[VmValue]| {
        let sum: i64 = args.iter().filter_map(|v| v.as_int()).sum();
        Ok(VmValue::Int(sum))
    });
    Reflect::set(&mut target, "count", VmValue::Int(1));
    Reflect::set(&mut target, "_secret", VmValue::Int(42));

    let r_log = Rc::clone(&reads);
    let w_log = Rc::clone(&writes);
    let handler = ProxyHandler {
        get: Some(Box::new(move |t, prop| {
            r_log.borrow_mut().push(String::from(prop));
            Ok(Reflect::get(t, prop))
        })),
        set: Some(Box::new(move |t, prop, val| {
            if let Some(n) = val.as_int() {
                if n < 0 {
                    return Err(ProxyError::TrapError(String::from("negative value")));
                }
                w_log.borrow_mut().push((String::from(prop), n));
            }
            Ok(Reflect::set(t, prop, val))
        })),
        has: Some(Box::new(|t, prop| {
            if prop.starts_with('_') {
                return Ok(false);
            }
            Ok(Reflect::has(t, prop))
        })),
        delete_property: None,
        apply: Some(Box::new(|t, args| {
            let base = Reflect::apply(t, args)?;
            Ok(VmValue::Int(base.as_int().unwrap_or(0) * 2))
        })),
        construct: None,
    };

    let (mut proxy, revoke) = JsProxy::revocable(target, handler);

    assert_eq!(proxy.get("count"), Ok(VmValue::Int(1)));
    assert_eq!(proxy.set("count", VmValue::Int(5)), Ok(true));
    assert!(matches!(
        proxy.set("count", VmValue::Int(-1)),
        Err(ProxyError::TrapError(_))
    ));
    assert_eq!(proxy.has("count"), Ok(true));
    assert_eq!(proxy.has("_secret"), Ok(false));
    assert_eq!(
        proxy.apply(&[VmValue::Int(3), VmValue::Int(4)]),
        Ok(VmValue::Int(14))
    );
    assert_eq!(reads.borrow().as_slice(), &["count"]);
    assert_eq!(writes.borrow().as_slice(), &[(String::from("count"), 5)]);

    // Revoking immediately rejects all subsequent operations with ProxyError::Revoked.
    revoke.revoke();
    assert!(proxy.is_revoked());
    assert_eq!(proxy.get("count"), Err(ProxyError::Revoked));
    assert_eq!(proxy.set("count", VmValue::Int(9)), Err(ProxyError::Revoked));
    assert_eq!(proxy.has("count"), Err(ProxyError::Revoked));
    assert_eq!(proxy.apply(&[]), Err(ProxyError::Revoked));
}

#[test]
fn wpt_intl_number_and_datetime_formatting() {
    let us_num = IntlNumberFormat::new("en-US");
    assert_eq!(us_num.format_f64(9_876_543.21), "9,876,543.21");
    assert_eq!(us_num.format_i64(-1024), "-1,024");
    assert_eq!(us_num.format_f64(-0.0), "0");

    let usd = IntlNumberFormat::currency("en-US", "USD");
    assert_eq!(usd.format_f64(1999.95), "$1,999.95");

    let eur = IntlNumberFormat::currency("de-DE", "EUR");
    assert_eq!(eur.format_f64(1234.5), "1.234,50 €");

    let jpy = IntlNumberFormat::currency("ja-JP", "JPY");
    assert_eq!(jpy.format_f64(15000.0), "¥15,000");

    let pct = IntlNumberFormat::percent("en-US");
    assert_eq!(pct.format_f64(0.85), "85%");

    // 2026-12-03T18:30:45Z -> 1796322645000 ms
    let epoch_ms: i64 = 1_796_322_645_000;
    let parts = DateTimeParts::from_epoch_ms(epoch_ms);
    assert_eq!(
        (parts.year, parts.month, parts.day, parts.hour, parts.minute, parts.second),
        (2026, 12, 3, 18, 30, 45)
    );

    let us_dt = IntlDateTimeFormat::with_styles(
        "en-US",
        Some(DateTimeStyle::Short),
        Some(DateTimeStyle::Short),
    );
    assert_eq!(us_dt.format_epoch_ms(epoch_ms), "12/3/2026, 6:30 PM");

    let de_dt = IntlDateTimeFormat::with_styles(
        "de-DE",
        Some(DateTimeStyle::Long),
        Some(DateTimeStyle::Medium),
    );
    assert_eq!(de_dt.format_epoch_ms(epoch_ms), "3. Dezember 2026, 18:30:45");
}

// ============================================================================
// 4. RegExp ReDoS checks (Thompson NFA runs in linear time)
// ============================================================================

#[test]
fn wpt_regexp_redos_freedom_linear_time_bounded() {
    // Classic catastrophic backtracking patterns that hang naive backtracking engines
    // (2^N blowup at N >= 30). Our Thompson NFA executes in O(N * M) time.
    let adversarial_patterns = [
        "(a+)+b",
        "(a|aa)+b",
        "(a+)+$",
        "([a-zA-Z]+)*@",
    ];
    let attack_input_short = format!("{}c", "a".repeat(500));
    let attack_input_long = format!("{}c", "a".repeat(2_000));

    let start = Instant::now();
    for pat in adversarial_patterns {
        let re = RegExp::new(pat, "").expect("compile adversarial pattern");
        assert!(!re.is_match(&attack_input_short), "pattern {pat} must not match");
        assert!(!re.is_match(&attack_input_long), "pattern {pat} must not match");
    }
    let elapsed = start.elapsed();
    assert!(
        elapsed.as_millis() < 2_000,
        "ReDoS adversarial suite took {:?}, expected bounded linear time",
        elapsed
    );

    // Positive match + capture groups + global exec/last_index + replace_all.
    let mut url_re = RegExp::new(r"([a-z]+)=([0-9]+)", "g").expect("compile query regex");
    let query = "page=2&limit=50&offset=100";
    let mut pairs = Vec::new();
    while let Some(m) = url_re.exec(query) {
        pairs.push((
            m.group(query, 1).unwrap().to_string(),
            m.group(query, 2).unwrap().to_string(),
        ));
    }
    assert_eq!(
        pairs,
        vec![
            (String::from("page"), String::from("2")),
            (String::from("limit"), String::from("50")),
            (String::from("offset"), String::from("100")),
        ]
    );
    assert_eq!(url_re.last_index, 0);
    assert_eq!(
        url_re.replace_all(query, "$1=X"),
        "page=X&limit=X&offset=X"
    );
}

// ============================================================================
// 5. TypedArray (Three.js/WebGL), ES Module Graph, and IndexedDB B-Tree
// ============================================================================

#[test]
fn wpt_typed_array_webgl_threejs_buffers_and_simd_ops() {
    // 1. Float32Array & Uint8Array zero-copy views + subarray clamping.
    let mut raw_bytes = [0u8; 32];
    {
        let mut fview = TypedSliceMut::<f32>::from_bytes_mut(&mut raw_bytes)
            .expect("aligned Float32Array view");
        assert_eq!(fview.len(), 8);
        fview.set(0, &[1.0, 2.0, 3.0, 4.0]).expect("set prefix");
        let mut sub = fview.subarray_mut(4, 8).expect("subarray");
        sub.fill(9.5);
    }
    let fview_ro = TypedSlice::<f32>::from_bytes(&raw_bytes).expect("ro f32 view");
    assert_eq!(fview_ro.as_slice(), &[1.0, 2.0, 3.0, 4.0, 9.5, 9.5, 9.5, 9.5]);
    assert_eq!(
        TypedSlice::<f32>::from_bytes(&raw_bytes[1..17]),
        Err(TypedArrayError::UnalignedBytes)
    );

    let u8_view = TypedSlice::<u8>::from_bytes(&raw_bytes).expect("Uint8Array view");
    assert_eq!(u8_view.byte_len(), 32);

    // 2. Three.js 4x4 translation matrix multiplication & batch vertex transform.
    #[rustfmt::skip]
    let translate_x = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        5.0, 0.0, 0.0, 1.0,
    ];
    #[rustfmt::skip]
    let translate_y = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 3.0, 0.0, 1.0,
    ];
    let mut combined = [0.0f32; 16];
    mat4_mul_f32(&translate_x, &translate_y, &mut combined);

    let mut verts = [1.0f32, 2.0, 3.0, -1.0, 0.0, 4.0];
    assert_eq!(mat4_transform_vec3_batch(&combined, &mut verts), Ok(2));
    assert!((verts[0] - 6.0).abs() < 1e-5);
    assert!((verts[1] - 5.0).abs() < 1e-5);
    assert!((verts[2] - 3.0).abs() < 1e-5);

    // 3. Batch normal normalization + morph-target lerp + interleaved VBO packing.
    let mut normals = [3.0f32, 4.0, 0.0, 0.0, 0.0, 5.0];
    assert_eq!(vec3_normalize_batch(&mut normals), Ok(2));
    assert!((normals[0] - 0.6).abs() < 1e-5);
    assert!((normals[1] - 0.8).abs() < 1e-5);
    assert!((normals[5] - 1.0).abs() < 1e-5);

    let mut lerped = [0.0f32; 3];
    assert_eq!(
        f32_lerp_batch(&[0.0, 10.0, 20.0], &[10.0, 30.0, 60.0], 0.25, &mut lerped),
        Ok(3)
    );
    assert_eq!(lerped, [2.5, 15.0, 30.0]);

    let uvs = [0.0f32, 1.0, 1.0, 0.0];
    let mut vbo = [0.0f32; 16]; // 2 vertices * (3 pos + 3 norm + 2 uv)
    assert_eq!(
        pack_interleaved_vbo(&verts, Some(&normals), Some(&uvs), &mut vbo),
        Ok(16)
    );
    assert_eq!(&vbo[6..8], &[0.0, 1.0]);
    assert_eq!(&vbo[14..16], &[1.0, 0.0]);

    // 4. Index buffer widening & Uint8ClampedArray texture conversion (round-half-to-even).
    let mut wide_idx = [0u32; 3];
    assert_eq!(u16_to_u32_indices(&[0, 1, 2], 100, &mut wide_idx), Ok(3));
    assert_eq!(wide_idx, [100, 101, 102]);

    let mut pixels = [0u8; 4];
    assert_eq!(
        f32_to_u8_clamped(&[-0.5, 0.5, 1.2, f32::NAN], 255.0, &mut pixels),
        Ok(4)
    );
    assert_eq!(pixels, [0, 128, 255, 0]);
    assert_eq!(to_uint8_clamp(2.5), 2); // round-half-to-even
    assert_eq!(to_uint8_clamp(3.5), 4);
}

#[test]
fn wpt_es_modules_import_map_cyclic_graph_and_live_bindings() {
    let mut graph = ModuleGraph::new();
    let mut import_map = ImportMap::new();
    import_map.insert("react", "https://app.local/vendor/react.js");
    graph
        .set_import_map(import_map)
        .expect("install import map");

    // Vendor leaf + circular pair (a.js <-> b.js) + app entrypoint.
    let react_id = graph
        .add_module(
            "https://app.local/vendor/react.js",
            "export const version = 19;",
        )
        .expect("add react");
    let a_id = graph
        .add_module(
            "https://app.local/src/a.js",
            "import { countB } from './b.js';\nexport let countA = 1;",
        )
        .expect("add a.js");
    let b_id = graph
        .add_module(
            "https://app.local/src/b.js",
            "import { countA } from './a.js';\nexport let countB = 2;",
        )
        .expect("add b.js");
    let entry_id = graph
        .add_module(
            "https://app.local/src/main.js",
            "import { version } from 'react';\nimport { countA } from './a.js';\nexport const ready = true;",
        )
        .expect("add main.js");

    let order = graph
        .link_and_freeze()
        .expect("link cyclic ES module graph")
        .to_vec();
    assert!(graph.is_frozen());
    assert!(graph.is_linked());
    assert!(graph.has_cycles());
    assert_eq!(order.len(), 4);

    // Leaf `react.js` must evaluate before `main.js`.
    let pos = |id| order.iter().position(|&m| m == id).unwrap();
    assert!(pos(react_id) < pos(entry_id));
    assert!(pos(a_id) < pos(entry_id));
    assert!(pos(b_id) < pos(entry_id));

    // Frozen graph rejects further mutations.
    assert_eq!(
        graph.add_module("https://app.local/late.js", "export const x = 1;"),
        Err(ModuleError::GraphFrozen)
    );

    // Verify cyclic live bindings & Temporal Dead Zone (Uninitialized -> live update).
    let mut store = graph.create_live_store().expect("create live store");
    let b_mod = graph.module(b_id).unwrap();
    let import_count_a = b_mod.resolve_import("countA").expect("resolved countA");
    assert!(import_count_a.is_live_cyclic);
    assert_eq!(
        store.read_resolved(import_count_a),
        Some(&BindingValue::Uninitialized)
    );

    // Mutate `countA` in a.js; b.js immediately observes the live updated value.
    store.set(a_id, "countA", BindingValue::Int(10));
    assert_eq!(
        store.read_resolved(import_count_a),
        Some(&BindingValue::Int(10))
    );
    store.set(a_id, "countA", BindingValue::Int(42));
    assert_eq!(
        store.read_resolved(import_count_a),
        Some(&BindingValue::Int(42))
    );
}

#[test]
fn wpt_indexeddb_btree_transactions_indexes_and_rollback() {
    let mut engine = IdbEngine::new();
    let db = engine.open_db("app_cache", 1).expect("open IndexedDB");

    // 1. VersionChange transaction: create object store + unique & multi-entry indexes.
    {
        let mut tx = db
            .transaction(&[], TransactionMode::VersionChange)
            .expect("versionchange tx");
        tx.create_object_store(
            "articles",
            ObjectStoreOptions::new().with_auto_increment(true),
        )
        .expect("create articles store");
        tx.create_index("articles", IndexSpec::new("by_slug", "slug", true, false))
            .expect("create unique slug index");
        tx.create_index("articles", IndexSpec::new("by_tag", "tags", false, true))
            .expect("create multi-entry tag index");
        tx.commit().expect("commit schema");
    }

    // 2. ReadWrite transaction: transactional CRUD + secondary index queries.
    let k1: IdbKey;
    let k2: IdbKey;
    {
        let mut tx = db
            .transaction(&["articles"], TransactionMode::ReadWrite)
            .expect("readwrite tx");
        k1 = tx
            .add(
                "articles",
                None,
                IdbRecord::from_text("hello-wasm")
                    .with_index_key("slug", IdbKey::string("wasm-intro"))
                    .with_index_keys(
                        "tags",
                        vec![IdbKey::string("rust"), IdbKey::string("wasm")],
                    ),
            )
            .expect("add article 1");
        k2 = tx
            .add(
                "articles",
                None,
                IdbRecord::from_text("hello-webgl")
                    .with_index_key("slug", IdbKey::string("webgl-3d"))
                    .with_index_keys(
                        "tags",
                        vec![IdbKey::string("webgl"), IdbKey::string("rust")],
                    ),
            )
            .expect("add article 2");

        // Unique index violation returns ConstraintError.
        let dup = tx.add(
            "articles",
            None,
            IdbRecord::from_text("duplicate-slug")
                .with_index_key("slug", IdbKey::string("wasm-intro")),
        );
        assert_eq!(dup, Err(IdbError::ConstraintError));
        tx.commit().expect("commit articles");
    }
    assert_eq!(k1, IdbKey::int(1));
    assert_eq!(k2, IdbKey::int(2));

    // 3. ReadOnly transaction: B-Tree range scan + multi-entry index lookup + write rejection.
    {
        let mut tx = db
            .transaction(&["articles"], TransactionMode::ReadOnly)
            .expect("readonly tx");
        let rec = tx
            .index_get("articles", "by_slug", &IdbKey::string("webgl-3d"))
            .expect("index_get")
            .expect("record exists");
        assert_eq!(rec.payload, b"hello-webgl");

        let rust_articles = tx
            .index_get_all(
                "articles",
                "by_tag",
                Some(&KeyRange::only(IdbKey::string("rust"))),
            )
            .expect("multi-entry tag scan");
        assert_eq!(rust_articles.len(), 2);

        let range = KeyRange::bound(IdbKey::int(1), IdbKey::int(2), false, false)
            .expect("valid bound");
        assert_eq!(tx.count("articles", Some(&range)).unwrap(), 2);

        assert_eq!(
            tx.put("articles", Some(IdbKey::int(99)), IdbRecord::from_text("ro")),
            Err(IdbError::ReadOnlyError)
        );
        tx.commit().expect("commit readonly");
    }

    // 4. Aborted ReadWrite transaction rolls back staged mutations completely.
    {
        let mut tx = db
            .transaction(&["articles"], TransactionMode::ReadWrite)
            .expect("rollback tx");
        tx.delete("articles", &k1).expect("staged delete");
        tx.put(
            "articles",
            Some(IdbKey::int(99)),
            IdbRecord::from_text("uncommitted"),
        )
        .expect("staged put");
        assert_eq!(tx.count("articles", None).unwrap(), 2);
        tx.abort();
    }

    // Original committed state is untouched after abort().
    let store = db.store("articles").expect("articles store");
    assert_eq!(store.count(None), 2);
    assert_eq!(store.get(&k1).unwrap().payload, b"hello-wasm");
    assert!(store.get(&IdbKey::int(99)).is_none());
}
