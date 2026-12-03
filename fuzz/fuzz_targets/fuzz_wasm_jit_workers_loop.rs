// SPDX-License-Identifier: GPL-3.0-only
#![no_main]

use std::cell::RefCell;
use std::rc::Rc;

use libfuzzer_sys::fuzz_target;
use sex_js::event_loop_timers::{AbortReason, EventLoop, PromiseId, TaskSource};
use sex_js::tier2_ssa_jit::{
    exec_ssa, optimize_ssa, DeoptReason, ExecOutcome, OsrManager, PolyIc, SsaFunction, SsaInst,
    SsaType, SsaValue, Tier2Heap,
};
use sex_js::wasm_js_bridge::{
    Atomics, CrossOriginIsolationPolicy, GlobalDescriptor, ImportObject, MemoryDescriptor,
    SharedArrayBuffer, TableDescriptor, TableElementType, WaitTicket, WasmError, WasmGlobal,
    WasmMemory, WasmTable, WasmValType, WasmValue, WebAssembly,
};
use sex_wasm::simd_threads::{AtomicLinearMemory, AtomicWaitTable, V128};
use sex_web::pku_tab_sandbox::SiteOrigin;
use sex_web::web_workers::{
    resolve_same_origin_script_url, BroadcastHub, MessageChannel, MessagePayload,
    SharedWorkerRegistry, TransferableBuffer, WorkerError, WorkerMessage, WorkerPool,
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

    fn next_i32(&mut self) -> i32 {
        let mut buf = [0u8; 4];
        for slot in &mut buf {
            *slot = self.next_u8();
        }
        i32::from_le_bytes(buf)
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

fn fuzz_wasm_js_bridge(c: &mut ByteCursor<'_>, raw: &[u8]) {
    // 1. Fuzz .wasm binary validator & compiler.
    let valid = WebAssembly::validate(raw);
    let compiled = WebAssembly::compile(raw);
    assert_eq!(
        valid,
        compiled.is_ok(),
        "WebAssembly::validate must agree with WebAssembly::compile"
    );

    if let Ok(module) = compiled {
        let _ = (
            module.exports(),
            module.imports(),
            module.sections(),
            module.types(),
            module.start_function(),
        );
        let mut imports = ImportObject::new();
        if let Ok(mem) = WasmMemory::new(MemoryDescriptor {
            initial: 1,
            maximum: Some(2),
            shared: false,
        }) {
            imports.add_memory("env", "memory", Rc::new(RefCell::new(mem)));
        }
        if let Ok(tbl) = WasmTable::new(TableDescriptor {
            element: TableElementType::FuncRef,
            initial: 2,
            maximum: Some(4),
        }) {
            imports.add_table("env", "table", Rc::new(RefCell::new(tbl)));
        }
        if let Ok(glob) = WasmGlobal::new(
            GlobalDescriptor {
                val_type: WasmValType::I32,
                mutable: true,
            },
            WasmValue::I32(0),
        ) {
            imports.add_global("env", "g", Rc::new(RefCell::new(glob)));
        }
        let _ = WebAssembly::instantiate_module(&module, &imports);
    }

    // 2. CrossOriginIsolationPolicy & SharedArrayBuffer + Atomics.
    let non_iso = CrossOriginIsolationPolicy::from_headers(Some("unsafe-none"), None);
    assert!(matches!(
        SharedArrayBuffer::new(64, non_iso),
        Err(WasmError::SecurityError(_))
    ));

    let coop = c.next_string(32);
    let coep = c.next_string(32);
    let _ = CrossOriginIsolationPolicy::from_headers(Some(&coop), Some(&coep));

    let isolated = CrossOriginIsolationPolicy::from_headers(
        Some("same-origin"),
        Some("require-corp"),
    );
    let sab_len = ((c.next_u8() as usize % 16) + 1) * 4;
    if let Ok(sab) = SharedArrayBuffer::new(sab_len, isolated) {
        let ops = (c.next_u8() as usize % 12) + 1;
        for _ in 0..ops {
            let idx = c.next_u8() as usize % 20; // intentionally probes OOB
            let v1 = c.next_i32();
            let v2 = c.next_i32();
            match c.next_u8() % 11 {
                0 => {
                    let _ = Atomics::load(&sab, idx);
                }
                1 => {
                    let _ = Atomics::store(&sab, idx, v1);
                }
                2 => {
                    let _ = Atomics::add(&sab, idx, v1);
                }
                3 => {
                    let _ = Atomics::sub(&sab, idx, v1);
                }
                4 => {
                    let _ = Atomics::and(&sab, idx, v1);
                }
                5 => {
                    let _ = Atomics::or(&sab, idx, v1);
                }
                6 => {
                    let _ = Atomics::xor(&sab, idx, v1);
                }
                7 => {
                    let _ = Atomics::exchange(&sab, idx, v1);
                }
                8 => {
                    let _ = Atomics::compare_exchange(&sab, idx, v1, v2);
                }
                9 => {
                    if let Ok(WaitTicket::Waiting(wid)) = Atomics::wait_enqueue(&sab, idx, v1) {
                        let _ = Atomics::notify(&sab, idx, Some(1));
                        let _ = Atomics::poll_wait(&sab, idx, wid, 5, Some(10));
                    }
                }
                _ => {
                    let _ = Atomics::wait(&sab, idx, v1, Some(1));
                    let _ = Atomics::waiter_count(&sab, idx);
                }
            }
        }
        let _ = sab.slice(0, sab_len / 2, isolated);
    }
}

fn fuzz_tier2_ssa_jit(c: &mut ByteCursor<'_>) {
    // 1. Fuzz-generated SSA function -> optimize_ssa -> exec_ssa with bounded fuel.
    let mut func = SsaFunction::new("fuzz_fn");
    let p0 = func.add_param(SsaType::Int32);
    let p1 = func.add_param(SsaType::Object);
    let ic0 = func.add_ic();

    let bb0 = func.add_block();
    let bb1 = func.add_block();
    let bb2 = func.add_block();

    let mut vals = vec![p0, p1];
    let n_insts = (c.next_u8() as usize % 10) + 2;
    for _ in 0..n_insts {
        let lhs = vals[(c.next_u8() as usize) % vals.len()];
        let rhs = vals[(c.next_u8() as usize) % vals.len()];
        let (ty, inst) = match c.next_u8() % 11 {
            0 => (SsaType::Int32, SsaInst::ConstI32(i32::from(c.next_u8()) - 64)),
            1 => (SsaType::Float64, SsaInst::ConstF64(c.next_raw_f64())),
            2 => (SsaType::Int32, SsaInst::AddI32 { lhs, rhs, deopt_pc: 1 }),
            3 => (SsaType::Int32, SsaInst::SubI32 { lhs, rhs, deopt_pc: 2 }),
            4 => (SsaType::Int32, SsaInst::MulI32 { lhs, rhs, deopt_pc: 3 }),
            5 => (SsaType::Float64, SsaInst::AddF64 { lhs, rhs }),
            6 => (SsaType::Float64, SsaInst::MulF64 { lhs, rhs }),
            7 => (SsaType::Bool, SsaInst::CmpLtI32 { lhs, rhs }),
            8 => (
                SsaType::Any,
                SsaInst::LoadPropIc {
                    obj: p1,
                    key: u64::from(c.next_u8() % 3),
                    ic_id: ic0,
                    deopt_pc: 4,
                },
            ),
            9 => (
                SsaType::Object,
                SsaInst::GuardShape {
                    obj: p1,
                    expected_shape: u32::from(c.next_u8() % 3),
                    deopt_pc: 5,
                },
            ),
            _ => (
                SsaType::Int32,
                SsaInst::GuardInt32 {
                    val: lhs,
                    deopt_pc: 6,
                },
            ),
        };
        let vid = func.push_inst(bb0, ty, inst);
        vals.push(vid);
    }

    let cond = func.push_inst(bb0, SsaType::Bool, SsaInst::CmpLtI32 { lhs: p0, rhs: vals[vals.len() - 1] });
    func.push_inst(
        bb0,
        SsaType::Any,
        SsaInst::Branch {
            cond,
            then_bb: bb1,
            else_bb: bb2,
        },
    );

    let v_then = func.push_inst(bb1, SsaType::Int32, SsaInst::ConstI32(c.next_i32()));
    func.push_inst(bb1, SsaType::Any, SsaInst::Return { val: Some(v_then) });

    let v_else = func.push_inst(bb2, SsaType::Int32, SsaInst::ConstI32(c.next_i32()));
    func.push_inst(bb2, SsaType::Any, SsaInst::Return { val: Some(v_else) });

    let _stats = optimize_ssa(&mut func);

    let mut heap = Tier2Heap::new();
    let obj = heap.alloc_object(1);
    heap.define_prop(obj, 0, SsaValue::Int32(42), 1);
    heap.define_prop(obj, 1, SsaValue::Float64(3.5), 2);

    let mut ics = vec![PolyIc::new()];
    let fuel = u64::from(c.next_u8() % 64) + 1;
    let outcome = exec_ssa(
        &func,
        &[SsaValue::Int32(i32::from(c.next_u8())), SsaValue::Object(obj)],
        &mut heap,
        &mut ics,
        fuel,
    );
    if let ExecOutcome::Deopt(frame) = outcome {
        assert!(frame.steps_executed <= fuel + 1);
    }

    // 2. Fuel bound invariant: infinite loop SSA function must deopt with FuelExhausted.
    let mut loop_fn = SsaFunction::new("infinite_loop");
    let loop_bb = loop_fn.add_block();
    let zero = loop_fn.push_inst(loop_bb, SsaType::Int32, SsaInst::ConstI32(0));
    let _ = loop_fn.push_inst(
        loop_bb,
        SsaType::Int32,
        SsaInst::AddI32 {
            lhs: zero,
            rhs: zero,
            deopt_pc: 99,
        },
    );
    loop_fn.push_inst(loop_bb, SsaType::Any, SsaInst::Jump { target: loop_bb });

    let _ = optimize_ssa(&mut loop_fn);
    let loop_fuel = u64::from(c.next_u8() % 32) + 4;
    let mut osr = OsrManager::new(4);
    for _ in 0..4 {
        let _ = osr.record_back_edge(10);
    }
    let _ = osr.compile_and_install(10, loop_fn);
    let loop_out = osr.enter_osr(10, &[], &mut heap, loop_fuel);
    assert!(
        matches!(
            loop_out,
            Some(ExecOutcome::Deopt(ref f)) if f.reason == DeoptReason::FuelExhausted
        ),
        "infinite loop in exec_ssa must terminate with FuelExhausted"
    );
}

fn fuzz_event_loop_timers(c: &mut ByteCursor<'_>) {
    let cap = usize::from(c.next_u8() % 24) + 4;
    let mut ev = EventLoop::new()
        .with_max_microtasks_per_checkpoint(cap)
        .with_starvation_limit(u32::from(c.next_u8() % 4) + 1)
        .with_max_timer_firings_per_advance(32);

    // 1. Fuzz macrotasks, timers, abort signals, and rejection tracking.
    let mut timer_ids = Vec::new();
    let mut signal_ids = Vec::new();
    let n_ops = (c.next_u8() as usize % 12) + 2;
    for i in 0..n_ops {
        match c.next_u8() % 7 {
            0 => {
                let src = TaskSource::ALL[(c.next_u8() as usize) % TaskSource::COUNT];
                ev.queue_task(src, |lp| {
                    lp.queue_microtask(|_| {});
                });
            }
            1 => {
                let delay = u64::from(c.next_u8() % 50);
                let tid = ev.set_timeout(delay, |lp| {
                    lp.queue_microtask(|_| {});
                });
                timer_ids.push(tid);
            }
            2 => {
                let interval = u64::from(c.next_u8() % 20) + 5;
                let tid = ev.set_interval(interval, |_| {});
                timer_ids.push(tid);
            }
            3 => {
                if let Some(tid) = timer_ids.pop() {
                    let _ = ev.clear_timeout(tid);
                }
            }
            4 => {
                let (cid, sid) = ev.create_abort_controller();
                signal_ids.push(sid);
                ev.on_abort(sid, |_| {});
                if c.next_bool() {
                    let _ = ev.abort_controller(cid, Some(AbortReason::Custom(String::from("fuzz"))));
                }
                let _ = (ev.signal_aborted(sid), ev.signal_throw_if_aborted(sid));
            }
            5 => {
                let t_sig = ev.abort_signal_timeout(u64::from(c.next_u8() % 30));
                signal_ids.push(t_sig);
                if signal_ids.len() >= 2 {
                    let _ = ev.abort_signal_any(&signal_ids[..2]);
                }
            }
            _ => {
                let pid = PromiseId(i as u64 + 1);
                ev.track_promise_rejection(pid, "rejected");
                if c.next_bool() {
                    ev.mark_promise_rejection_handled(pid);
                }
            }
        }
    }

    let _ = ev.advance_time_ms(u64::from(c.next_u8() % 100));
    let _ = ev.run_until_idle(16);
    for tid in timer_ids {
        let _ = ev.clear_interval(tid);
    }

    // 2. Runaway microtask cap invariant: recursive microtask re-queuing must stop at `cap`.
    fn spawn_runaway(lp: &mut EventLoop) {
        lp.queue_microtask(spawn_runaway);
    }
    ev.queue_microtask(spawn_runaway);
    let report = ev.perform_microtask_checkpoint();
    assert!(
        report.hit_limit,
        "runaway microtask chain must hit checkpoint cap"
    );
    assert_eq!(
        report.drained, cap,
        "checkpoint must drain exactly cap={} microtasks before halting",
        cap
    );
    let _ = ev.stats();
}

fn fuzz_simd_threads(c: &mut ByteCursor<'_>) {
    // 1. V128 lane & arithmetic ops.
    let mut b_a = [0u8; 16];
    let mut b_b = [0u8; 16];
    let mut b_m = [0u8; 16];
    for i in 0..16 {
        b_a[i] = c.next_u8();
        b_b[i] = c.next_u8();
        b_m[i] = c.next_u8();
    }
    let va = V128::from_bytes(b_a);
    let vb = V128::from_bytes(b_b);
    let vm = V128::from_bytes(b_m);

    let _ = (
        va.to_u128(),
        va.to_i8x16(),
        va.to_i16x8(),
        va.to_i32x4(),
        va.to_f32x4(),
        va.to_i64x2(),
        va.to_f64x2(),
        va.v128_and(vb),
        va.v128_or(vb),
        va.v128_xor(vb),
        va.v128_not(),
        va.v128_any_true(),
        va.v128_bitselect(vb, vm),
    );
    let _ = (
        va.f32x4_add(vb),
        va.f32x4_sub(vb),
        va.f32x4_mul(vb),
        va.f32x4_div(vb),
        va.f32x4_min(vb),
        va.f32x4_max(vb),
        va.f32x4_sqrt(),
        va.f32x4_abs(),
        va.f32x4_neg(),
        va.f32x4_pmin(vb),
        va.f32x4_pmax(vb),
        va.f32x4_fma(vb, vm),
        va.f32x4_dot(vb),
    );
    let shift = u32::from(c.next_u8());
    let _ = (
        va.i32x4_add(vb),
        va.i32x4_sub(vb),
        va.i32x4_mul(vb),
        va.i32x4_shl(shift),
        va.i32x4_shr_s(shift),
        va.i32x4_shr_u(shift),
        va.i32x4_dot_i16x8_s(vb),
        va.i32x4_bitmask(),
        va.u8x16_swizzle(vb),
        va.i8x16_shuffle(vb, b_m),
        va.i8x16_add_sat_s(vb),
        va.i8x16_add_sat_u(vb),
        va.i8x16_sub_sat_s(vb),
        va.i8x16_sub_sat_u(vb),
        va.u8x16_avgr(vb),
        va.i16x8_add_sat_s(vb),
        va.i16x8_add_sat_u(vb),
        va.i16x8_extmul_low_s(vb),
        va.i16x8_extmul_high_u(vb),
        va.i16x8_q15mulr_sat(vb),
    );

    // 2. AtomicLinearMemory (aligned, misaligned, OOB, wait32/wait64/notify).
    let mem_size = ((c.next_u8() as usize % 8) + 2) * 16;
    let mut mem = AtomicLinearMemory::new(mem_size);
    let _ = mem.v128_store(0, va);
    let _ = mem.v128_load(0);

    let ops = (c.next_u8() as usize % 12) + 2;
    for i in 0..ops {
        let addr = c.next_u8() as usize % (mem_size + 16); // intentionally tests unaligned & OOB
        let v32 = c.next_i32();
        let v64 = c.next_i64();
        match c.next_u8() % 11 {
            0 => {
                let _ = mem.i32_atomic_load(addr);
            }
            1 => {
                let _ = mem.i32_atomic_store(addr, v32);
            }
            2 => {
                let _ = mem.i32_atomic_rmw_add(addr, v32);
            }
            3 => {
                let _ = mem.i32_atomic_rmw_sub(addr, v32);
            }
            4 => {
                let _ = mem.i32_atomic_rmw_and(addr, v32);
            }
            5 => {
                let _ = mem.i32_atomic_rmw_or(addr, v32);
            }
            6 => {
                let _ = mem.i32_atomic_rmw_xor(addr, v32);
            }
            7 => {
                let _ = mem.i32_atomic_rmw_xchg(addr, v32);
            }
            8 => {
                let _ = mem.i32_atomic_rmw_cmpxchg(addr, v32, c.next_i32());
            }
            9 => {
                let _ = mem.i64_atomic_store(addr, v64);
                let _ = mem.i64_atomic_load(addr);
                let _ = mem.i64_atomic_rmw_cmpxchg(addr, v64, c.next_i64());
            }
            _ => {
                let timeout = if c.next_bool() { 0 } else { 100 };
                let _ = mem.memory_atomic_wait32(addr, v32, i as u64 + 1, timeout);
                let _ = mem.memory_atomic_wait64(addr, v64, i as u64 + 100, timeout);
                let _ = mem.memory_atomic_notify(addr, 2);
                let _ = mem.waiter_count(addr);
            }
        }
    }
    let _ = mem.take_woken_waiters();

    // 3. AtomicWaitTable cooperative wait/notify.
    let wait_table = AtomicWaitTable::new();
    let _ = wait_table.notify(0, 1);
    let _ = (wait_table.waiter_count(0), wait_table.total_waiters());
}

fn fuzz_web_workers(c: &mut ByteCursor<'_>) {
    let origin_a = SiteOrigin::parse("https://app.kaleidoscope.local").expect("valid origin A");
    let origin_b = SiteOrigin::parse("https://other.kaleidoscope.local").expect("valid origin B");

    // 1. Fuzz same-origin script URL resolver + enforce cross-origin rejection.
    let fuzz_url = c.next_string(96);
    let _ = resolve_same_origin_script_url(&origin_a, &fuzz_url);
    assert!(matches!(
        resolve_same_origin_script_url(&origin_a, "https://other.kaleidoscope.local/worker.js"),
        Err(WorkerError::SecurityError { .. })
    ));

    // 2. TransferableBuffer detach invariant.
    let buf_bytes = c.next_bytes(64).to_vec();
    let expected_len = buf_bytes.len();
    let mut tb = TransferableBuffer::new(buf_bytes.clone());
    assert!(!tb.is_detached());
    assert_eq!(tb.byte_length(), expected_len);

    let msg = WorkerMessage::with_transfers(
        MessagePayload::text(c.next_string(32)),
        &mut [&mut tb],
        Vec::new(),
    )
    .expect("attached buffer transfer must succeed");
    assert!(tb.is_detached(), "transferred buffer must be detached");
    assert_eq!(tb.byte_length(), 0, "detached buffer byte_length must be 0");
    assert_eq!(tb.as_bytes(), Err(WorkerError::DetachedBuffer));
    assert_eq!(tb.transfer(), Err(WorkerError::DetachedBuffer));

    // 3. WorkerPool lifecycle & origin isolation.
    let mut pool = WorkerPool::with_max_workers_per_origin(4);
    assert!(matches!(
        pool.spawn(&origin_a, "https://other.kaleidoscope.local/evil.js", "evil"),
        Err(WorkerError::SecurityError { .. })
    ));

    if let Ok(wid) = pool.spawn(&origin_a, "/worker.js", "w1") {
        let _ = pool.post_message(wid, msg);
        if let Ok(Some(received)) = pool.worker_recv_message(wid) {
            assert_eq!(received.transferred_buffers.len(), 1);
            assert_eq!(
                received.transferred_buffers[0].as_bytes().ok(),
                Some(buf_bytes.as_slice())
            );
        }
        let _ = pool.worker_post_message(wid, WorkerMessage::new(MessagePayload::Int(c.next_i64())));
        let _ = pool.recv_message(wid);
        let _ = pool.terminate(wid);
        assert_eq!(
            pool.post_message(wid, WorkerMessage::new(MessagePayload::Null)),
            Err(WorkerError::Terminated)
        );
    }
    let _ = pool.terminate_origin(&origin_a);
    let _ = pool.reap_terminated();

    // 4. MessageChannel / MessagePort & SharedWorkerRegistry.
    let (mut port1, mut port2) = MessageChannel::new().into_ports();
    port1.start();
    port2.start();
    let _ = port1.post_message(WorkerMessage::new(MessagePayload::Bool(c.next_bool())));
    let _ = port2.recv();
    port1.close();
    port2.close();

    let mut shared = SharedWorkerRegistry::new();
    if let Ok((sw_id, mut client_port)) = shared.connect(&origin_a, "/shared.js", "sw") {
        client_port.start();
        let _ = client_port.post_message(WorkerMessage::new(MessagePayload::text("ping")));
        let _ = shared.recv_any(sw_id);
        let _ = shared.broadcast_to_ports(sw_id, MessagePayload::text("pong"));
        let _ = client_port.recv();
        client_port.close();
        let _ = shared.gc();
    }

    // 5. BroadcastHub origin isolation invariant.
    let mut hub = BroadcastHub::new();
    let ch_name = c.next_string(24);
    let a1 = hub.open(&origin_a, &ch_name);
    let a2 = hub.open(&origin_a, &ch_name);
    let b1 = hub.open(&origin_b, &ch_name);
    let delivered = hub
        .post_message(a1, MessagePayload::text("secret"))
        .expect("open broadcast channel must post");
    assert_eq!(delivered, 1, "only same-origin peer should receive broadcast");
    assert!(hub.recv(a1).ok().flatten().is_none(), "sender must not self-echo");
    assert!(hub.recv(a2).ok().flatten().is_some(), "same-origin peer must receive");
    assert!(
        hub.recv(b1).ok().flatten().is_none(),
        "cross-origin subscriber must never receive broadcast"
    );
    let _ = hub.close(a1);
    let _ = hub.close(a2);
    let _ = hub.close(b1);
}

fuzz_target!(|data: &[u8]| {
    if data.is_empty() || data.len() > MAX_INPUT_LEN {
        return;
    }

    let mode = data[0];
    let payload = &data[1..];
    let mut cursor = ByteCursor::new(payload);

    match mode % 6 {
        0 => fuzz_wasm_js_bridge(&mut cursor, payload),
        1 => fuzz_tier2_ssa_jit(&mut cursor),
        2 => fuzz_event_loop_timers(&mut cursor),
        3 => fuzz_simd_threads(&mut cursor),
        4 => fuzz_web_workers(&mut cursor),
        _ => {
            fuzz_wasm_js_bridge(&mut cursor, payload);
            fuzz_tier2_ssa_jit(&mut cursor);
            fuzz_event_loop_timers(&mut cursor);
            fuzz_simd_threads(&mut cursor);
            fuzz_web_workers(&mut cursor);
        }
    }
});
