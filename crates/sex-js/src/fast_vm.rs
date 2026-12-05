// SPDX-License-Identifier: GPL-3.0-only
//! Unified `#![no_std]` + `alloc` Register/Bytecode Fast VM for Kaleidoscope JS.
//!
//! Wires together all five core runtime subsystems into a single cohesive execution
//! engine:
//! - **Hidden Classes & Inline Caches** ([`ShapeTable`] + [`PropertyIc`]): O(1)
//!   monomorphic and polymorphic property loads/stores with zero heap allocation on
//!   cache hit.
//! - **Generational & Incremental GC** ([`GenGcHeap`]): fast bump-pointer nursery
//!   object allocation, generational + tri-color write barriers on object property
//!   stores, and budgeted incremental mark/sweep steps at VM safepoints.
//! - **String Interning** ([`StringInterner`] + [`InternedStr`]): O(1) interned
//!   property keys and string values.
//! - **Linear-Time RegExp** ([`RegExp`]): O(N*M) Thompson NFA matching opcode with
//!   zero catastrophic backtracking.
//! - **Promise & Microtask Draining** ([`PromiseRuntime`] + [`MicrotaskQueue`]):
//!   in-VM promise creation/resolution and strict FIFO microtask draining.
//!
//! Includes a deterministic instruction fuel budget and [`VmMetrics`] telemetry
//! tracking IC hit rates, GC steps, allocations, and microtasks drained.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::generational_gc::{GcConfig, GcRef, GcStats, GenGcHeap, MajorPhase};
use crate::promise_microtask::{
    MicrotaskQueue, Promise, PromiseId, PromiseRuntime, PromiseValue,
};
use crate::regexp_engine::{RegExp, RegExpError};
use crate::shape_ic::{PropertyIc, ShapeTable, SlotObject};
use crate::string_intern::{InternStats, InternedStr, StringInterner};

/// GC heap object tag for JS `SlotObject` instances.
pub const OBJECT_GC_TAG: u32 = 1;

/// Nominal nursery byte size reserved per JS object header in [`GenGcHeap`].
const OBJECT_NURSERY_BYTES: usize = 64;

/// Register index inside a VM call frame.
pub type Reg = u16;
/// Index into a function's constant pool.
pub type ConstIdx = u16;
/// Index into a function's inline-cache table.
pub type IcSlot = u16;
/// Index of a registered bytecode function in [`FastVm`].
pub type FuncId = u16;
/// Index of a compiled [`RegExp`] in [`FastVm`].
pub type RegexIdx = u16;

/// Tagged runtime value stored in VM registers and object property slots.
///
/// Deliberately `Copy` so register moves and IC-accelerated slot reads/writes
/// perform zero heap allocations.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VmValue {
    Undefined,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(InternedStr),
    Obj(GcRef),
    Promise(PromiseId),
    Func(FuncId),
    Regex(RegexIdx),
}

impl Default for VmValue {
    fn default() -> Self {
        Self::Undefined
    }
}

impl VmValue {
    /// ECMAScript-style truthiness check used by [`FastOp::JumpIfFalse`].
    #[inline]
    pub fn is_truthy(self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(b) => b,
            Self::Int(n) => n != 0,
            Self::Float(f) => f != 0.0 && !f.is_nan(),
            Self::Str(_) | Self::Obj(_) | Self::Promise(_) | Self::Func(_) | Self::Regex(_) => true,
        }
    }

    #[inline]
    pub const fn as_int(self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(n),
            _ => None,
        }
    }

    #[inline]
    pub const fn as_float(self) -> Option<f64> {
        match self {
            Self::Float(f) => Some(f),
            Self::Int(n) => Some(n as f64),
            _ => None,
        }
    }

    #[inline]
    pub const fn as_obj(self) -> Option<GcRef> {
        match self {
            Self::Obj(r) => Some(r),
            _ => None,
        }
    }

    #[inline]
    pub const fn as_str(self) -> Option<InternedStr> {
        match self {
            Self::Str(s) => Some(s),
            _ => None,
        }
    }

    #[inline]
    pub const fn as_promise(self) -> Option<PromiseId> {
        match self {
            Self::Promise(id) => Some(id),
            _ => None,
        }
    }

    /// Converts this [`VmValue`] into a [`PromiseValue`] for [`PromiseRuntime`].
    pub fn to_promise_value(self, interner: &StringInterner) -> PromiseValue {
        match self {
            Self::Undefined => PromiseValue::Undefined,
            Self::Null => PromiseValue::Null,
            Self::Bool(b) => PromiseValue::Bool(b),
            Self::Int(n) => PromiseValue::Int(n),
            Self::Float(f) => PromiseValue::Float(f),
            Self::Str(id) => {
                PromiseValue::String(String::from(interner.resolve(id).unwrap_or("")))
            }
            Self::Obj(r) => PromiseValue::String(format!("[object #{}:{}]", r.index(), r.epoch())),
            Self::Promise(p) => PromiseValue::String(format!("[Promise #{}]", p.0)),
            Self::Func(f) => PromiseValue::String(format!("[Function #{}]", f)),
            Self::Regex(rx) => PromiseValue::String(format!("[RegExp #{}]", rx)),
        }
    }

    /// Converts a [`PromiseValue`] back into a [`VmValue`].
    pub fn from_promise_value(val: &PromiseValue, interner: &mut StringInterner) -> Self {
        match val {
            PromiseValue::Undefined => Self::Undefined,
            PromiseValue::Null => Self::Null,
            PromiseValue::Bool(b) => Self::Bool(*b),
            PromiseValue::Int(n) => Self::Int(*n),
            PromiseValue::Float(f) => Self::Float(*f),
            PromiseValue::String(s) => Self::Str(interner.intern(s)),
            PromiseValue::Error(e) => Self::Str(interner.intern(e)),
            PromiseValue::Array(_) | PromiseValue::Settled { .. } => Self::Undefined,
        }
    }
}

/// Compact register-based bytecode instruction set for [`FastVm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FastOp {
    /// `regs[dst] = consts[idx]`
    LoadConst { dst: Reg, idx: ConstIdx },
    /// `regs[dst] = regs[src]`
    Move { dst: Reg, src: Reg },
    /// `regs[dst] = regs[lhs] + regs[rhs]` (numeric add or interned string concat).
    Add { dst: Reg, lhs: Reg, rhs: Reg },
    /// `regs[dst] = regs[lhs] - regs[rhs]`
    Sub { dst: Reg, lhs: Reg, rhs: Reg },
    /// `regs[dst] = regs[lhs] * regs[rhs]`
    Mul { dst: Reg, lhs: Reg, rhs: Reg },
    /// `regs[dst] = Bool(regs[lhs] < regs[rhs])`
    LessThan { dst: Reg, lhs: Reg, rhs: Reg },
    /// `regs[dst] = Bool(regs[lhs] == regs[rhs])`
    Equal { dst: Reg, lhs: Reg, rhs: Reg },
    /// Allocates a new hidden-class object in the GC nursery and stores its handle in `regs[dst]`.
    NewObject { dst: Reg },
    /// Inline-cached property load: `regs[dst] = regs[obj].[key]` using inline cache `ic`.
    GetPropIc {
        dst: Reg,
        obj: Reg,
        key: InternedStr,
        ic: IcSlot,
    },
    /// Inline-cached property store: `regs[obj].[key] = regs[val]` using inline cache `ic`.
    /// Fires [`GenGcHeap::write_barrier`] when storing an object reference.
    SetPropIc {
        obj: Reg,
        key: InternedStr,
        val: Reg,
        ic: IcSlot,
    },
    /// Calls function in `regs[func]` with `argc` arguments starting at `regs[arg_base]`,
    /// storing the return value in `regs[dst]`.
    Call {
        dst: Reg,
        func: Reg,
        arg_base: Reg,
        argc: u8,
    },
    /// Unconditional branch to instruction index `target`.
    Jump { target: u32 },
    /// Conditional branch to instruction index `target` when `!regs[cond].is_truthy()`.
    JumpIfFalse { cond: Reg, target: u32 },
    /// Executes linear-time compiled `RegExp` `regex` against string `regs[input]`.
    /// Stores the matched substring (`VmValue::Str`) on match, or `VmValue::Null` on miss.
    RegexMatch {
        dst: Reg,
        regex: RegexIdx,
        input: Reg,
    },
    /// Allocates a new pending Promise in [`PromiseRuntime`] and stores it in `regs[dst]`.
    NewPromise { dst: Reg },
    /// Resolves `regs[promise]` with `regs[val]`.
    /// If `regs[promise]` is not already a `VmValue::Promise`, creates a fulfilled Promise
    /// with `regs[val]` and stores its [`PromiseId`] in `regs[promise]`.
    ResolvePromise { promise: Reg, val: Reg },
    /// Explicitly drains all queued microtasks in strict FIFO order.
    DrainMicrotasks,
    /// Returns `regs[src]` from the current call frame.
    Return { src: Reg },
}

/// Compiled bytecode function executed by [`FastVm`].
#[derive(Clone, Debug)]
pub struct FastFunction {
    pub name: String,
    pub num_regs: u16,
    pub param_count: u8,
    pub code: Vec<FastOp>,
    pub consts: Vec<VmValue>,
    pub ics: Vec<PropertyIc>,
}

impl FastFunction {
    /// Creates a new bytecode function with `num_regs` registers and `ic_count` inline caches.
    pub fn new(
        name: impl Into<String>,
        num_regs: u16,
        param_count: u8,
        code: Vec<FastOp>,
        consts: Vec<VmValue>,
        ic_count: usize,
    ) -> Self {
        Self {
            name: name.into(),
            num_regs: num_regs.max(param_count as u16).max(1),
            param_count,
            code,
            consts,
            ics: vec![PropertyIc::new(); ic_count],
        }
    }

    /// Returns a read-only view of this function's inline-cache table.
    #[inline]
    pub fn ics(&self) -> &[PropertyIc] {
        &self.ics
    }
}

/// Configuration knobs for [`FastVm`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmConfig {
    /// Maximum instructions executed per top-level [`FastVm::call`] invocation.
    pub fuel_budget: u64,
    /// Execute a GC safepoint check every `gc_safepoint_interval` instructions (0 disables auto-steps).
    pub gc_safepoint_interval: u64,
    /// Work units performed per incremental GC mark/sweep step.
    pub gc_work_budget: usize,
    /// Live-object watermark that triggers an incremental major GC cycle when idle.
    pub gc_major_trigger_objects: usize,
    /// Maximum call-frame recursion depth.
    pub max_call_depth: usize,
    /// Automatically drain the [`MicrotaskQueue`] after top-level execution completes.
    pub auto_drain_microtasks: bool,
    /// Underlying generational GC heap configuration.
    pub gc_config: GcConfig,
}

impl Default for VmConfig {
    fn default() -> Self {
        Self {
            fuel_budget: 1_000_000,
            gc_safepoint_interval: 128,
            gc_work_budget: 16,
            gc_major_trigger_objects: 64,
            max_call_depth: 128,
            auto_drain_microtasks: true,
            gc_config: GcConfig::default(),
        }
    }
}

/// Runtime telemetry counters for [`FastVm`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VmMetrics {
    pub instructions_executed: u64,
    pub fuel_remaining: u64,
    pub ic_hits: u64,
    pub ic_misses: u64,
    pub gc_steps_executed: u64,
    pub gc_mark_steps: u64,
    pub gc_sweep_steps: u64,
    pub gc_minor_collections: u64,
    pub gc_write_barriers: u64,
    pub objects_allocated: u64,
    pub regex_matches_run: u64,
    pub promises_resolved: u64,
    pub microtasks_drained: u64,
    pub calls_executed: u64,
}

impl VmMetrics {
    /// Inline-cache hit rate in basis points (`0..=10_000`, where `10_000 == 100.00%`).
    #[inline]
    pub const fn ic_hit_rate_bps(&self) -> u32 {
        let total = self.ic_hits + self.ic_misses;
        if total == 0 {
            0
        } else {
            ((self.ic_hits * 10_000) / total) as u32
        }
    }

    /// Inline-cache hit rate as a fraction in `[0.0, 1.0]`.
    #[inline]
    pub fn ic_hit_rate(&self) -> f64 {
        let total = self.ic_hits + self.ic_misses;
        if total == 0 {
            0.0
        } else {
            self.ic_hits as f64 / total as f64
        }
    }
}

/// Execution errors returned by [`FastVm`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VmError {
    FuelExhausted,
    StackOverflow,
    InvalidFunction(FuncId),
    InvalidRegister(Reg),
    InvalidConst(ConstIdx),
    InvalidIc(IcSlot),
    InvalidRegex(RegexIdx),
    InvalidJumpTarget(u32),
    TypeError(&'static str),
    DeadObject(GcRef),
    RegExpCompile(RegExpError),
}

struct ObjectSlotEntry {
    gc_ref: GcRef,
    object: SlotObject<VmValue>,
}

struct CallFrame {
    func_id: FuncId,
    pc: usize,
    regs: Vec<VmValue>,
    return_dst: Option<Reg>,
}

/// Converts a pinned [`InternedStr`] handle into a collision-free `u64` key for [`ShapeTable`].
#[inline(always)]
const fn interned_key_hash(key: InternedStr) -> u64 {
    // Non-zero tag in upper 32 bits ensures key_hash is never 0 (root sentinel).
    0x4B4A_5301_0000_0000u64 | (key.raw() as u64)
}

/// Unified Kaleidoscope JS Fast VM.
pub struct FastVm {
    config: VmConfig,
    shapes: ShapeTable,
    heap: GenGcHeap,
    /// Dense side-table mapping `GcRef::index()` -> `(epoch, SlotObject<VmValue>)`.
    objects: Vec<Option<ObjectSlotEntry>>,
    interner: StringInterner,
    regexes: Vec<RegExp>,
    promises: PromiseRuntime,
    functions: Vec<FastFunction>,
    /// Persistent VM roots (e.g. module/global objects) kept alive across GCs.
    vm_roots: Vec<GcRef>,
    metrics: VmMetrics,
}

impl Default for FastVm {
    fn default() -> Self {
        Self::new()
    }
}

impl FastVm {
    /// Creates a new [`FastVm`] with [`VmConfig::default`].
    pub fn new() -> Self {
        Self::with_config(VmConfig::default())
    }

    /// Creates a new [`FastVm`] with custom [`VmConfig`].
    pub fn with_config(config: VmConfig) -> Self {
        Self {
            heap: GenGcHeap::with_config(config.gc_config),
            shapes: ShapeTable::new(),
            objects: Vec::new(),
            interner: StringInterner::new(),
            regexes: Vec::new(),
            promises: PromiseRuntime::new(),
            functions: Vec::new(),
            vm_roots: Vec::new(),
            metrics: VmMetrics {
                fuel_remaining: config.fuel_budget,
                ..VmMetrics::default()
            },
            config,
        }
    }

    /// Returns the VM configuration.
    #[inline]
    pub const fn config(&self) -> VmConfig {
        self.config
    }

    /// Returns a snapshot of VM execution, IC, and GC telemetry.
    #[inline]
    pub const fn metrics(&self) -> VmMetrics {
        self.metrics
    }

    /// Returns a snapshot of underlying [`GenGcHeap`] telemetry.
    #[inline]
    pub const fn gc_stats(&self) -> GcStats {
        self.heap.stats()
    }

    /// Returns a snapshot of underlying [`StringInterner`] telemetry.
    #[inline]
    pub const fn intern_stats(&self) -> InternStats {
        self.interner.stats()
    }

    /// Returns a read-only reference to the [`ShapeTable`].
    #[inline]
    pub const fn shapes(&self) -> &ShapeTable {
        &self.shapes
    }

    /// Returns a read-only reference to the [`GenGcHeap`].
    #[inline]
    pub const fn heap(&self) -> &GenGcHeap {
        &self.heap
    }

    /// Returns a mutable reference to the [`GenGcHeap`].
    #[inline]
    pub fn heap_mut(&mut self) -> &mut GenGcHeap {
        &mut self.heap
    }

    /// Returns a read-only reference to the [`StringInterner`].
    #[inline]
    pub const fn interner(&self) -> &StringInterner {
        &self.interner
    }

    /// Returns a read-only reference to the [`PromiseRuntime`].
    #[inline]
    pub const fn promises(&self) -> &PromiseRuntime {
        &self.promises
    }

    /// Returns a mutable reference to the [`PromiseRuntime`].
    #[inline]
    pub fn promises_mut(&mut self) -> &mut PromiseRuntime {
        &mut self.promises
    }

    /// Returns a read-only reference to the [`MicrotaskQueue`].
    #[inline]
    pub fn microtasks(&self) -> &MicrotaskQueue {
        self.promises.microtasks()
    }

    /// Interns a property key as a pinned string (never swept/evicted) for O(1) key equality.
    #[inline]
    pub fn intern_key(&mut self, key: &str) -> InternedStr {
        self.interner.intern_pinned(key)
    }

    /// Interns a dynamic string value.
    #[inline]
    pub fn intern_str(&mut self, s: &str) -> InternedStr {
        self.interner.intern(s)
    }

    /// Resolves an [`InternedStr`] back to its UTF-8 slice.
    #[inline]
    pub fn resolve_str(&self, id: InternedStr) -> Option<&str> {
        self.interner.resolve(id)
    }

    /// Compiles and registers a [`RegExp`], returning its [`RegexIdx`].
    pub fn compile_regex(&mut self, pattern: &str, flags: &str) -> Result<RegexIdx, VmError> {
        let rx = RegExp::new(pattern, flags).map_err(VmError::RegExpCompile)?;
        let idx = self.regexes.len() as RegexIdx;
        self.regexes.push(rx);
        Ok(idx)
    }

    /// Registers a [`FastFunction`] and returns its [`FuncId`].
    pub fn add_function(&mut self, func: FastFunction) -> FuncId {
        let id = self.functions.len() as FuncId;
        self.functions.push(func);
        id
    }

    /// Returns a read-only reference to a registered function.
    #[inline]
    pub fn function(&self, id: FuncId) -> Option<&FastFunction> {
        self.functions.get(id as usize)
    }

    /// Registers an object as a persistent VM GC root.
    pub fn add_root(&mut self, r: GcRef) {
        if self.heap.is_alive(r) && !self.vm_roots.contains(&r) {
            self.vm_roots.push(r);
            self.heap.add_root(r);
        }
    }

    /// Unregisters a persistent VM GC root.
    pub fn remove_root(&mut self, r: GcRef) {
        if let Some(pos) = self.vm_roots.iter().position(|&x| x == r) {
            self.vm_roots.swap_remove(pos);
        }
        self.heap.remove_root(r);
    }

    /// Allocates a new hidden-class object in the GC nursery.
    pub fn alloc_object(&mut self) -> GcRef {
        let minor_before = self.heap.stats().minor_collections;
        let gc_ref = self.heap.alloc_sized(OBJECT_GC_TAG, OBJECT_NURSERY_BYTES);
        let minor_after = self.heap.stats().minor_collections;
        if minor_after > minor_before {
            self.metrics.gc_minor_collections += minor_after - minor_before;
            self.prune_dead_object_slots();
        }

        let idx = gc_ref.index() as usize;
        if idx >= self.objects.len() {
            self.objects.resize_with(idx + 1, || None);
        }
        self.objects[idx] = Some(ObjectSlotEntry {
            gc_ref,
            object: SlotObject::new(),
        });
        self.metrics.objects_allocated += 1;
        gc_ref
    }

    /// Reads a property from a live object outside bytecode execution.
    pub fn get_property(&self, obj_ref: GcRef, key: InternedStr) -> Option<VmValue> {
        let slot_obj = self.get_slot_object(obj_ref)?;
        let slot = self
            .shapes
            .lookup_slot(slot_obj.shape(), interned_key_hash(key))?;
        slot_obj.get_slot(slot).copied()
    }

    /// Sets a property on a live object outside bytecode execution (with GC write barrier).
    pub fn set_property(
        &mut self,
        obj_ref: GcRef,
        key: InternedStr,
        val: VmValue,
    ) -> Result<(), VmError> {
        let old_child = self.write_slot_slow(obj_ref, key, val)?.1;
        self.update_gc_edges(obj_ref, old_child, val);
        Ok(())
    }

    /// Drains all queued microtasks in strict FIFO order and updates [`VmMetrics`].
    pub fn drain_microtasks(&mut self) -> usize {
        let drained = self.promises.drain_microtasks();
        self.metrics.microtasks_drained += drained as u64;
        drained
    }

    /// Executes one budgeted incremental GC step (starting a major cycle if needed).
    ///
    /// Returns `true` if a GC step was performed.
    pub fn gc_step(&mut self, work_budget: usize, extra_roots: &[GcRef]) -> bool {
        let budget = work_budget.max(1);
        match self.heap.major_phase() {
            MajorPhase::Idle => {
                if self.heap.live_object_count() >= self.config.gc_major_trigger_objects
                    || !extra_roots.is_empty()
                {
                    self.heap.start_major_gc_with_roots(extra_roots);
                    let _ = self.heap.step_mark(budget);
                    self.metrics.gc_steps_executed += 1;
                    self.metrics.gc_mark_steps += 1;
                    true
                } else {
                    false
                }
            }
            MajorPhase::Marking => {
                let _ = self.heap.step_mark(budget);
                self.metrics.gc_steps_executed += 1;
                self.metrics.gc_mark_steps += 1;
                true
            }
            MajorPhase::Sweeping => {
                let done = self.heap.step_sweep(budget);
                self.metrics.gc_steps_executed += 1;
                self.metrics.gc_sweep_steps += 1;
                if done {
                    self.prune_dead_object_slots();
                }
                true
            }
        }
    }

    /// Executes `func_id` with `args` under the configured fuel budget.
    pub fn call(&mut self, func_id: FuncId, args: &[VmValue]) -> Result<VmValue, VmError> {
        let first_frame = self.make_frame(func_id, args, None)?;
        let mut frames = Vec::with_capacity(8);
        frames.push(first_frame);

        let mut fuel = self.config.fuel_budget;
        let safepoint_interval = self.config.gc_safepoint_interval;
        let gc_work_budget = self.config.gc_work_budget;
        let mut steps_since_safepoint: u64 = 0;

        self.metrics.calls_executed += 1;

        let result = loop {
            if fuel == 0 {
                self.metrics.fuel_remaining = 0;
                break Err(VmError::FuelExhausted);
            }

            // Budgeted incremental GC safepoint check.
            if safepoint_interval > 0 {
                steps_since_safepoint += 1;
                if steps_since_safepoint >= safepoint_interval {
                    steps_since_safepoint = 0;
                    if self.heap.major_phase() != MajorPhase::Idle
                        || self.heap.live_object_count() >= self.config.gc_major_trigger_objects
                    {
                        let roots = Self::collect_frame_roots(&frames);
                        self.gc_step(gc_work_budget, &roots);
                    }
                }
            }

            let frame_idx = frames.len() - 1;
            let func_id = frames[frame_idx].func_id;
            let pc = frames[frame_idx].pc;

            let op = match self.functions[func_id as usize].code.get(pc).copied() {
                Some(op) => op,
                None => {
                    // Implicit `return undefined` at end of bytecode stream.
                    let popped = frames.pop().unwrap();
                    if let Some(caller) = frames.last_mut() {
                        if let Some(dst) = popped.return_dst {
                            if let Some(slot) = caller.regs.get_mut(dst as usize) {
                                *slot = VmValue::Undefined;
                            }
                        }
                        continue;
                    } else {
                        break Ok(VmValue::Undefined);
                    }
                }
            };

            frames[frame_idx].pc = pc + 1;
            fuel -= 1;
            self.metrics.instructions_executed += 1;

            match op {
                FastOp::LoadConst { dst, idx } => {
                    let val = *self.functions[func_id as usize]
                        .consts
                        .get(idx as usize)
                        .ok_or(VmError::InvalidConst(idx))?;
                    set_reg(&mut frames[frame_idx].regs, dst, val)?;
                }
                FastOp::Move { dst, src } => {
                    let val = get_reg(&frames[frame_idx].regs, src)?;
                    set_reg(&mut frames[frame_idx].regs, dst, val)?;
                }
                FastOp::Add { dst, lhs, rhs } => {
                    let a = get_reg(&frames[frame_idx].regs, lhs)?;
                    let b = get_reg(&frames[frame_idx].regs, rhs)?;
                    let out = match (a, b) {
                        (VmValue::Int(x), VmValue::Int(y)) => VmValue::Int(x.wrapping_add(y)),
                        (VmValue::Float(x), VmValue::Float(y)) => VmValue::Float(x + y),
                        (VmValue::Int(x), VmValue::Float(y)) => VmValue::Float(x as f64 + y),
                        (VmValue::Float(x), VmValue::Int(y)) => VmValue::Float(x + y as f64),
                        (VmValue::Str(sa), VmValue::Str(sb)) => {
                            let mut combined = String::new();
                            if let Some(s) = self.interner.resolve(sa) {
                                combined.push_str(s);
                            }
                            if let Some(s) = self.interner.resolve(sb) {
                                combined.push_str(s);
                            }
                            VmValue::Str(self.interner.intern(&combined))
                        }
                        _ => break Err(VmError::TypeError("Add expects numeric or string operands")),
                    };
                    set_reg(&mut frames[frame_idx].regs, dst, out)?;
                }
                FastOp::Sub { dst, lhs, rhs } => {
                    let a = get_reg(&frames[frame_idx].regs, lhs)?;
                    let b = get_reg(&frames[frame_idx].regs, rhs)?;
                    let out = match (a, b) {
                        (VmValue::Int(x), VmValue::Int(y)) => VmValue::Int(x.wrapping_sub(y)),
                        (VmValue::Float(x), VmValue::Float(y)) => VmValue::Float(x - y),
                        (VmValue::Int(x), VmValue::Float(y)) => VmValue::Float(x as f64 - y),
                        (VmValue::Float(x), VmValue::Int(y)) => VmValue::Float(x - y as f64),
                        _ => break Err(VmError::TypeError("Sub expects numeric operands")),
                    };
                    set_reg(&mut frames[frame_idx].regs, dst, out)?;
                }
                FastOp::Mul { dst, lhs, rhs } => {
                    let a = get_reg(&frames[frame_idx].regs, lhs)?;
                    let b = get_reg(&frames[frame_idx].regs, rhs)?;
                    let out = match (a, b) {
                        (VmValue::Int(x), VmValue::Int(y)) => VmValue::Int(x.wrapping_mul(y)),
                        (VmValue::Float(x), VmValue::Float(y)) => VmValue::Float(x * y),
                        (VmValue::Int(x), VmValue::Float(y)) => VmValue::Float(x as f64 * y),
                        (VmValue::Float(x), VmValue::Int(y)) => VmValue::Float(x * y as f64),
                        _ => break Err(VmError::TypeError("Mul expects numeric operands")),
                    };
                    set_reg(&mut frames[frame_idx].regs, dst, out)?;
                }
                FastOp::LessThan { dst, lhs, rhs } => {
                    let a = get_reg(&frames[frame_idx].regs, lhs)?;
                    let b = get_reg(&frames[frame_idx].regs, rhs)?;
                    let out = match (a, b) {
                        (VmValue::Int(x), VmValue::Int(y)) => VmValue::Bool(x < y),
                        (VmValue::Float(x), VmValue::Float(y)) => VmValue::Bool(x < y),
                        (VmValue::Int(x), VmValue::Float(y)) => VmValue::Bool((x as f64) < y),
                        (VmValue::Float(x), VmValue::Int(y)) => VmValue::Bool(x < (y as f64)),
                        _ => break Err(VmError::TypeError("LessThan expects numeric operands")),
                    };
                    set_reg(&mut frames[frame_idx].regs, dst, out)?;
                }
                FastOp::Equal { dst, lhs, rhs } => {
                    let a = get_reg(&frames[frame_idx].regs, lhs)?;
                    let b = get_reg(&frames[frame_idx].regs, rhs)?;
                    set_reg(&mut frames[frame_idx].regs, dst, VmValue::Bool(a == b))?;
                }
                FastOp::NewObject { dst } => {
                    // Protect live frame roots if nursery triggers a minor GC scavenge.
                    if self.heap.needs_minor_gc(OBJECT_NURSERY_BYTES) {
                        let roots = Self::collect_frame_roots(&frames);
                        self.heap.minor_gc_with_roots(&roots);
                        self.metrics.gc_minor_collections += 1;
                        self.prune_dead_object_slots();
                    }
                    let obj_ref = self.alloc_object();
                    set_reg(&mut frames[frame_idx].regs, dst, VmValue::Obj(obj_ref))?;
                }
                FastOp::GetPropIc { dst, obj, key, ic } => {
                    let obj_val = get_reg(&frames[frame_idx].regs, obj)?;
                    let obj_ref = match obj_val {
                        VmValue::Obj(r) => r,
                        _ => break Err(VmError::TypeError("GetPropIc expects an object")),
                    };
                    let val = self.exec_get_prop_ic(func_id, ic, obj_ref, key)?;
                    set_reg(&mut frames[frame_idx].regs, dst, val)?;
                }
                FastOp::SetPropIc { obj, key, val, ic } => {
                    let obj_val = get_reg(&frames[frame_idx].regs, obj)?;
                    let obj_ref = match obj_val {
                        VmValue::Obj(r) => r,
                        _ => break Err(VmError::TypeError("SetPropIc expects an object")),
                    };
                    let prop_val = get_reg(&frames[frame_idx].regs, val)?;
                    self.exec_set_prop_ic(func_id, ic, obj_ref, key, prop_val)?;
                }
                FastOp::Call {
                    dst,
                    func,
                    arg_base,
                    argc,
                } => {
                    if frames.len() >= self.config.max_call_depth {
                        break Err(VmError::StackOverflow);
                    }
                    let callee_val = get_reg(&frames[frame_idx].regs, func)?;
                    let callee_id = match callee_val {
                        VmValue::Func(id) => id,
                        _ => break Err(VmError::TypeError("Call expects a function handle")),
                    };
                    let mut call_args = Vec::with_capacity(argc as usize);
                    for i in 0..argc {
                        let r = arg_base
                            .checked_add(i as u16)
                            .ok_or(VmError::InvalidRegister(arg_base))?;
                        call_args.push(get_reg(&frames[frame_idx].regs, r)?);
                    }
                    let new_frame = self.make_frame(callee_id, &call_args, Some(dst))?;
                    frames.push(new_frame);
                    self.metrics.calls_executed += 1;
                }
                FastOp::Jump { target } => {
                    let code_len = self.functions[func_id as usize].code.len();
                    if (target as usize) > code_len {
                        break Err(VmError::InvalidJumpTarget(target));
                    }
                    frames[frame_idx].pc = target as usize;
                }
                FastOp::JumpIfFalse { cond, target } => {
                    let cond_val = get_reg(&frames[frame_idx].regs, cond)?;
                    if !cond_val.is_truthy() {
                        let code_len = self.functions[func_id as usize].code.len();
                        if (target as usize) > code_len {
                            break Err(VmError::InvalidJumpTarget(target));
                        }
                        frames[frame_idx].pc = target as usize;
                    }
                }
                FastOp::RegexMatch { dst, regex, input } => {
                    let in_val = get_reg(&frames[frame_idx].regs, input)?;
                    let str_id = match in_val {
                        VmValue::Str(id) => id,
                        _ => break Err(VmError::TypeError("RegexMatch expects a string input")),
                    };
                    let rx = self
                        .regexes
                        .get(regex as usize)
                        .ok_or(VmError::InvalidRegex(regex))?;
                    let haystack = self.interner.resolve(str_id).unwrap_or("");
                    let matched_slice = rx.find(haystack).map(|m| String::from(m.as_str(haystack)));
                    self.metrics.regex_matches_run += 1;
                    let out = match matched_slice {
                        Some(s) => VmValue::Str(self.interner.intern(&s)),
                        None => VmValue::Null,
                    };
                    set_reg(&mut frames[frame_idx].regs, dst, out)?;
                }
                FastOp::NewPromise { dst } => {
                    let pid = self.promises.create_pending();
                    set_reg(&mut frames[frame_idx].regs, dst, VmValue::Promise(pid))?;
                }
                FastOp::ResolvePromise { promise, val } => {
                    let p_val = get_reg(&frames[frame_idx].regs, promise)?;
                    let v = get_reg(&frames[frame_idx].regs, val)?;
                    let pv = v.to_promise_value(&self.interner);
                    match p_val {
                        VmValue::Promise(pid) => {
                            self.promises.fulfill(pid, pv);
                        }
                        _ => {
                            let pid = Promise::resolve(&mut self.promises, pv);
                            set_reg(&mut frames[frame_idx].regs, promise, VmValue::Promise(pid))?;
                        }
                    }
                    self.metrics.promises_resolved += 1;
                }
                FastOp::DrainMicrotasks => {
                    self.drain_microtasks();
                }
                FastOp::Return { src } => {
                    let ret_val = get_reg(&frames[frame_idx].regs, src)?;
                    let popped = frames.pop().unwrap();
                    if let Some(caller) = frames.last_mut() {
                        if let Some(dst) = popped.return_dst {
                            set_reg(&mut caller.regs, dst, ret_val)?;
                        }
                    } else {
                        break Ok(ret_val);
                    }
                }
            }
        };

        self.metrics.fuel_remaining = fuel;
        if result.is_ok() && self.config.auto_drain_microtasks {
            self.drain_microtasks();
        }
        result
    }

    fn make_frame(
        &self,
        func_id: FuncId,
        args: &[VmValue],
        return_dst: Option<Reg>,
    ) -> Result<CallFrame, VmError> {
        let func = self
            .functions
            .get(func_id as usize)
            .ok_or(VmError::InvalidFunction(func_id))?;
        let mut regs = vec![VmValue::Undefined; func.num_regs as usize];
        let copy_count = args.len().min(func.param_count as usize).min(regs.len());
        regs[..copy_count].copy_from_slice(&args[..copy_count]);
        Ok(CallFrame {
            func_id,
            pc: 0,
            regs,
            return_dst,
        })
    }

    fn collect_frame_roots(frames: &[CallFrame]) -> Vec<GcRef> {
        let mut roots = Vec::new();
        for frame in frames {
            for &val in &frame.regs {
                if let VmValue::Obj(r) = val {
                    roots.push(r);
                }
            }
        }
        roots
    }

    #[inline]
    fn get_slot_object(&self, r: GcRef) -> Option<&SlotObject<VmValue>> {
        if !self.heap.is_alive(r) {
            return None;
        }
        let entry = self.objects.get(r.index() as usize)?.as_ref()?;
        if entry.gc_ref == r {
            Some(&entry.object)
        } else {
            None
        }
    }

    #[inline]
    fn get_slot_object_mut(&mut self, r: GcRef) -> Option<&mut SlotObject<VmValue>> {
        if !self.heap.is_alive(r) {
            return None;
        }
        let entry = self.objects.get_mut(r.index() as usize)?.as_mut()?;
        if entry.gc_ref == r {
            Some(&mut entry.object)
        } else {
            None
        }
    }

    fn exec_get_prop_ic(
        &mut self,
        func_id: FuncId,
        ic_slot: IcSlot,
        obj_ref: GcRef,
        key: InternedStr,
    ) -> Result<VmValue, VmError> {
        if !self.heap.is_alive(obj_ref) {
            return Err(VmError::DeadObject(obj_ref));
        }
        let shape_id = self
            .get_slot_object(obj_ref)
            .ok_or(VmError::DeadObject(obj_ref))?
            .shape();

        let ic = self.functions[func_id as usize]
            .ics
            .get_mut(ic_slot as usize)
            .ok_or(VmError::InvalidIc(ic_slot))?;

        let slot = if let Some(hit_slot) = ic.lookup_fast(shape_id) {
            self.metrics.ic_hits += 1;
            Some(hit_slot)
        } else {
            self.metrics.ic_misses += 1;
            ic.get_or_update(&self.shapes, shape_id, interned_key_hash(key))
        };

        let Some(slot_idx) = slot else {
            return Ok(VmValue::Undefined);
        };
        let slot_obj = self
            .get_slot_object(obj_ref)
            .ok_or(VmError::DeadObject(obj_ref))?;
        Ok(slot_obj
            .get_slot(slot_idx)
            .copied()
            .unwrap_or(VmValue::Undefined))
    }

    fn exec_set_prop_ic(
        &mut self,
        func_id: FuncId,
        ic_slot: IcSlot,
        obj_ref: GcRef,
        key: InternedStr,
        val: VmValue,
    ) -> Result<(), VmError> {
        if !self.heap.is_alive(obj_ref) {
            return Err(VmError::DeadObject(obj_ref));
        }
        let shape_id = self
            .get_slot_object(obj_ref)
            .ok_or(VmError::DeadObject(obj_ref))?
            .shape();

        let fast_slot = {
            let ic = self.functions[func_id as usize]
                .ics
                .get(ic_slot as usize)
                .ok_or(VmError::InvalidIc(ic_slot))?;
            ic.lookup_fast(shape_id)
        };

        let old_child = if let Some(slot_idx) = fast_slot {
            // Monomorphic/Polymorphic IC HIT: direct O(1) slot overwrite!
            self.metrics.ic_hits += 1;
            let slot_obj = self
                .get_slot_object_mut(obj_ref)
                .ok_or(VmError::DeadObject(obj_ref))?;
            let cell = slot_obj
                .get_slot_mut(slot_idx)
                .ok_or(VmError::DeadObject(obj_ref))?;
            let prev = *cell;
            *cell = val;
            prev.as_obj()
        } else {
            // IC MISS: transition shape (or find existing slot) and warm the IC.
            self.metrics.ic_misses += 1;
            let (new_shape, prev_obj) = self.write_slot_slow(obj_ref, key, val)?;
            let ic = self.functions[func_id as usize]
                .ics
                .get_mut(ic_slot as usize)
                .ok_or(VmError::InvalidIc(ic_slot))?;
            let _ = ic.get_or_update(&self.shapes, new_shape, interned_key_hash(key));
            prev_obj
        };

        self.update_gc_edges(obj_ref, old_child, val);
        Ok(())
    }

    fn write_slot_slow(
        &mut self,
        obj_ref: GcRef,
        key: InternedStr,
        val: VmValue,
    ) -> Result<(u32, Option<GcRef>), VmError> {
        let key_hash = interned_key_hash(key);
        if !self.heap.is_alive(obj_ref) {
            return Err(VmError::DeadObject(obj_ref));
        }
        let entry = self
            .objects
            .get_mut(obj_ref.index() as usize)
            .and_then(|o| o.as_mut())
            .filter(|e| e.gc_ref == obj_ref)
            .ok_or(VmError::DeadObject(obj_ref))?;

        let prev_obj = self
            .shapes
            .lookup_slot(entry.object.shape(), key_hash)
            .and_then(|s| entry.object.get_slot(s).copied())
            .and_then(VmValue::as_obj);

        entry.object.set_property(&mut self.shapes, key_hash, val);
        Ok((entry.object.shape(), prev_obj))
    }

    fn update_gc_edges(&mut self, parent: GcRef, old_child: Option<GcRef>, new_val: VmValue) {
        if let Some(old) = old_child {
            let _ = self.heap.remove_edge(parent, old);
        }
        if let VmValue::Obj(child) = new_val {
            let before = self.heap.stats().write_barriers_triggered;
            let _ = self.heap.add_edge(parent, child);
            let after = self.heap.stats().write_barriers_triggered;
            if after > before {
                self.metrics.gc_write_barriers += after - before;
            }
        }
    }

    fn prune_dead_object_slots(&mut self) {
        for slot in &mut self.objects {
            let dead = match slot {
                Some(entry) => !self.heap.is_alive(entry.gc_ref),
                None => false,
            };
            if dead {
                *slot = None;
            }
        }
    }
}

#[inline(always)]
fn get_reg(regs: &[VmValue], r: Reg) -> Result<VmValue, VmError> {
    regs.get(r as usize)
        .copied()
        .ok_or(VmError::InvalidRegister(r))
}

#[inline(always)]
fn set_reg(regs: &mut [VmValue], r: Reg, val: VmValue) -> Result<(), VmError> {
    let slot = regs
        .get_mut(r as usize)
        .ok_or(VmError::InvalidRegister(r))?;
    *slot = val;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promise_microtask::{PromiseState, ReactionResult};
    use alloc::boxed::Box;
    use alloc::rc::Rc;
    use core::cell::RefCell;

    #[test]
    fn ic_accelerated_hot_property_loop_achieves_high_hit_rate() {
        let mut vm = FastVm::new();
        let key_x = vm.intern_key("x");
        let key_y = vm.intern_key("y");

        // Build a hot loop:
        // r0 = obj ({ x: 0, y: 3 })
        // r1 = i (0)
        // r2 = limit (1000)
        // r3 = 1
        // r4 = cond / temp
        // r5 = cur_x
        // r6 = cur_y
        // loop:
        //   if !(i < 1000) goto end
        //   r5 = r0.x   (IC 2)
        //   r6 = r0.y   (IC 3)
        //   r5 = r5 + r6
        //   r0.x = r5   (IC 0)
        //   r1 = r1 + r3
        //   goto loop
        // end:
        //   return r0.x (IC 4)
        let func = FastFunction::new(
            "hot_prop_loop",
            7,
            0,
            vec![
                FastOp::NewObject { dst: 0 },                    // 0
                FastOp::LoadConst { dst: 1, idx: 0 },            // 1: r1 = 0
                FastOp::LoadConst { dst: 2, idx: 1 },            // 2: r2 = 1000
                FastOp::LoadConst { dst: 3, idx: 2 },            // 3: r3 = 1
                FastOp::LoadConst { dst: 6, idx: 3 },            // 4: r6 = 3
                FastOp::SetPropIc { obj: 0, key: key_x, val: 1, ic: 0 }, // 5: obj.x = 0
                FastOp::SetPropIc { obj: 0, key: key_y, val: 6, ic: 1 }, // 6: obj.y = 3
                // loop header (pc = 7):
                FastOp::LessThan { dst: 4, lhs: 1, rhs: 2 },     // 7
                FastOp::JumpIfFalse { cond: 4, target: 14 },     // 8
                FastOp::GetPropIc { dst: 5, obj: 0, key: key_x, ic: 2 }, // 9
                FastOp::GetPropIc { dst: 6, obj: 0, key: key_y, ic: 3 }, // 10
                FastOp::Add { dst: 5, lhs: 5, rhs: 6 },          // 11
                FastOp::SetPropIc { obj: 0, key: key_x, val: 5, ic: 0 }, // 12
                FastOp::Add { dst: 1, lhs: 1, rhs: 3 },          // 13 -> wait, need jump back!
            ],
            vec![
                VmValue::Int(0),
                VmValue::Int(1000),
                VmValue::Int(1),
                VmValue::Int(3),
            ],
            5,
        );
        // Fix up loop jump & epilogue cleanly.
        let mut func = func;
        func.code[8] = FastOp::JumpIfFalse { cond: 4, target: 15 };
        func.code.push(FastOp::Jump { target: 7 }); // 14
        func.code.push(FastOp::GetPropIc {
            dst: 5,
            obj: 0,
            key: key_x,
            ic: 4,
        }); // 15
        func.code.push(FastOp::Return { src: 5 }); // 16

        let fid = vm.add_function(func);
        let result = vm.call(fid, &[]).expect("hot loop should succeed");
        assert_eq!(result, VmValue::Int(3000));

        let m = vm.metrics();
        // 3000 loop accesses + 2 initial sets + 1 final get = 3003 property ops.
        // Only the very first observation at each IC site misses (5 misses max).
        assert!(m.ic_hits >= 2995, "expected >= 2995 IC hits, got {}", m.ic_hits);
        assert!(
            m.ic_hit_rate_bps() >= 9950,
            "expected >= 99.50% IC hit rate, got {} bps",
            m.ic_hit_rate_bps()
        );
        // Verify loop ICs settled in Monomorphic state.
        let f = vm.function(fid).unwrap();
        assert!(f.ics()[2].is_monomorphic());
        assert!(f.ics()[3].is_monomorphic());
    }

    #[test]
    fn polymorphic_ic_handles_multiple_shapes() {
        let mut vm = FastVm::new();
        let k_a = vm.intern_key("a");
        let k_b = vm.intern_key("b");
        let k_c = vm.intern_key("c");

        // Create two objects with different property insertion orders (different shapes).
        let obj1 = vm.alloc_object();
        vm.add_root(obj1);
        vm.set_property(obj1, k_a, VmValue::Int(10)).unwrap();
        vm.set_property(obj1, k_b, VmValue::Int(20)).unwrap();

        let obj2 = vm.alloc_object();
        vm.add_root(obj2);
        vm.set_property(obj2, k_c, VmValue::Int(99)).unwrap();
        vm.set_property(obj2, k_a, VmValue::Int(30)).unwrap();

        // Function read_a(obj) { return obj.a; }
        let read_a = FastFunction::new(
            "read_a",
            2,
            1,
            vec![
                FastOp::GetPropIc {
                    dst: 1,
                    obj: 0,
                    key: k_a,
                    ic: 0,
                },
                FastOp::Return { src: 1 },
            ],
            vec![],
            1,
        );
        let fid = vm.add_function(read_a);

        // Call 10 times alternating shapes.
        let mut sum = 0i64;
        for _ in 0..5 {
            sum += vm.call(fid, &[VmValue::Obj(obj1)]).unwrap().as_int().unwrap();
            sum += vm.call(fid, &[VmValue::Obj(obj2)]).unwrap().as_int().unwrap();
        }
        assert_eq!(sum, 200);
        assert!(vm.function(fid).unwrap().ics()[0].is_polymorphic());
        assert_eq!(vm.metrics().ic_misses, 2);
        assert_eq!(vm.metrics().ic_hits, 8);
    }

    #[test]
    fn incremental_gc_steps_during_allocation_loop() {
        let config = VmConfig {
            fuel_budget: 200_000,
            gc_safepoint_interval: 16,
            gc_work_budget: 4,
            gc_major_trigger_objects: 8,
            gc_config: GcConfig {
                nursery_capacity_bytes: 512,
                tenure_threshold: 1,
                large_object_threshold: 256,
            },
            ..VmConfig::default()
        };
        let mut vm = FastVm::with_config(config);
        let key_child = vm.intern_key("child");

        // Allocate a surviving root object, then churn 40 transient objects in a loop
        // while linking the latest one onto root.child (exercising write barriers + minor & major GC).
        let func = FastFunction::new(
            "gc_churn",
            6,
            0,
            vec![
                FastOp::NewObject { dst: 0 },         // 0: root
                FastOp::LoadConst { dst: 1, idx: 0 }, // 1: i = 0
                FastOp::LoadConst { dst: 2, idx: 1 }, // 2: limit = 40
                FastOp::LoadConst { dst: 3, idx: 2 }, // 3: step = 1
                // loop (pc = 4):
                FastOp::LessThan { dst: 4, lhs: 1, rhs: 2 }, // 4
                FastOp::JumpIfFalse { cond: 4, target: 10 }, // 5
                FastOp::NewObject { dst: 5 },                // 6: transient obj
                FastOp::SetPropIc {
                    obj: 0,
                    key: key_child,
                    val: 5,
                    ic: 0,
                }, // 7
                FastOp::Add { dst: 1, lhs: 1, rhs: 3 },      // 8
                FastOp::Jump { target: 4 },                  // 9
                FastOp::Return { src: 0 },                   // 10
            ],
            vec![VmValue::Int(0), VmValue::Int(40), VmValue::Int(1)],
            1,
        );
        let fid = vm.add_function(func);
        let root_val = vm.call(fid, &[]).expect("gc churn loop should succeed");
        let root_ref = root_val.as_obj().expect("expected surviving root object");

        // Root object must still be alive after minor & incremental major GC steps.
        assert!(vm.heap().is_alive(root_ref));
        let m = vm.metrics();
        assert!(m.gc_steps_executed > 0, "expected incremental GC steps to run");
        assert!(m.gc_minor_collections > 0, "expected nursery minor GC scavenges");
        assert!(
            vm.gc_stats().objects_reclaimed > 0,
            "expected dead transient objects to be reclaimed"
        );
    }

    #[test]
    fn promise_resolution_and_microtask_flush() {
        let mut vm = FastVm::new();
        let pending = vm.promises_mut().create_pending();
        let log: Rc<RefCell<Vec<i64>>> = Rc::new(RefCell::new(Vec::new()));
        let log_clone = Rc::clone(&log);

        let derived = vm.promises_mut().then(
            pending,
            Some(Box::new(move |_rt, val| {
                if let PromiseValue::Int(n) = val {
                    log_clone.borrow_mut().push(n);
                    ReactionResult::Value(PromiseValue::Int(n * 2))
                } else {
                    ReactionResult::Value(PromiseValue::Undefined)
                }
            })),
            None,
        );

        let func = FastFunction::new(
            "resolve_and_flush",
            2,
            0,
            vec![
                FastOp::LoadConst { dst: 0, idx: 0 },
                FastOp::LoadConst { dst: 1, idx: 1 },
                FastOp::ResolvePromise { promise: 0, val: 1 },
                FastOp::DrainMicrotasks,
                FastOp::Return { src: 0 },
            ],
            vec![VmValue::Promise(pending), VmValue::Int(21)],
            0,
        );
        let fid = vm.add_function(func);
        let res = vm.call(fid, &[]).expect("promise resolve should succeed");
        assert_eq!(res, VmValue::Promise(pending));
        assert_eq!(*log.borrow(), vec![21]);
        assert_eq!(
            vm.promises().state(derived),
            Some(&PromiseState::Fulfilled(PromiseValue::Int(42)))
        );
        assert!(vm.microtasks().is_empty());
        assert_eq!(vm.metrics().promises_resolved, 1);
        assert!(vm.metrics().microtasks_drained >= 1);
    }

    #[test]
    fn regexp_match_opcode_matches_and_misses() {
        let mut vm = FastVm::new();
        let rx = vm.compile_regex(r"kaleido-[0-9]+", "i").unwrap();
        let hay_hit = vm.intern_str("engine: Kaleido-2026 ready");
        let hay_miss = vm.intern_str("no match here");

        let func = FastFunction::new(
            "regex_test",
            3,
            1,
            vec![
                FastOp::RegexMatch {
                    dst: 1,
                    regex: rx,
                    input: 0,
                },
                FastOp::Return { src: 1 },
            ],
            vec![],
            0,
        );
        let fid = vm.add_function(func);

        let hit = vm.call(fid, &[VmValue::Str(hay_hit)]).unwrap();
        assert_eq!(vm.resolve_str(hit.as_str().unwrap()), Some("Kaleido-2026"));

        let miss = vm.call(fid, &[VmValue::Str(hay_miss)]).unwrap();
        assert_eq!(miss, VmValue::Null);
        assert_eq!(vm.metrics().regex_matches_run, 2);
    }

    #[test]
    fn call_opcode_and_fuel_budget_enforcement() {
        let mut vm = FastVm::with_config(VmConfig {
            fuel_budget: 50,
            ..VmConfig::default()
        });

        // add_mul(a, b) = (a + b) * 2
        let helper = FastFunction::new(
            "add_mul",
            4,
            2,
            vec![
                FastOp::Add { dst: 2, lhs: 0, rhs: 1 },
                FastOp::LoadConst { dst: 3, idx: 0 },
                FastOp::Mul { dst: 2, lhs: 2, rhs: 3 },
                FastOp::Return { src: 2 },
            ],
            vec![VmValue::Int(2)],
            0,
        );
        let helper_id = vm.add_function(helper);

        let main = FastFunction::new(
            "main",
            4,
            0,
            vec![
                FastOp::LoadConst { dst: 0, idx: 0 }, // func
                FastOp::LoadConst { dst: 1, idx: 1 }, // arg0 = 7
                FastOp::LoadConst { dst: 2, idx: 2 }, // arg1 = 8
                FastOp::Call {
                    dst: 3,
                    func: 0,
                    arg_base: 1,
                    argc: 2,
                },
                FastOp::Return { src: 3 },
            ],
            vec![VmValue::Func(helper_id), VmValue::Int(7), VmValue::Int(8)],
            0,
        );
        let main_id = vm.add_function(main);
        assert_eq!(vm.call(main_id, &[]).unwrap(), VmValue::Int(30));

        // Infinite loop must trip FuelExhausted cleanly.
        let inf = FastFunction::new("inf", 1, 0, vec![FastOp::Jump { target: 0 }], vec![], 0);
        let inf_id = vm.add_function(inf);
        assert_eq!(vm.call(inf_id, &[]), Err(VmError::FuelExhausted));
        assert_eq!(vm.metrics().fuel_remaining, 0);
    }
}
