// SPDX-License-Identifier: GPL-3.0-only
//! `#![no_std]` + `alloc` ECMAScript Promise/A+ state machine, FIFO microtask queue,
//! and `async`/`await` state-machine suspender.
//!
//! Provides:
//! - [`PromiseState`] (`Pending`, `Fulfilled`, `Rejected`) and [`PromiseId`] handle.
//! - [`MicrotaskQueue`] with strict FIFO microtask scheduling and draining.
//! - [`PromiseRuntime`] + [`Promise`] combinators: `.then`, `.catch`, `.finally`,
//!   `Promise::resolve`, `Promise::reject`, `Promise::all`, `Promise::race`,
//!   and `Promise::all_settled`.
//! - Chaining cycle detection (Promise/A+ 2.3.1) and promise adoption (2.3.2).
//! - Unhandled rejection tracking (`unhandled_rejections`, `handled_after_rejection`).
//! - [`AsyncTaskRunner`] for ECMAScript `async`/`await` resumable state machines with
//!   synchronous preamble execution and microtask-tick suspension on `await`.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;

/// Unique identifier for a Promise managed by [`PromiseRuntime`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PromiseId(pub u64);

/// Outcome tag used by [`Promise::all_settled`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettledStatus {
    Fulfilled,
    Rejected,
}

/// Runtime value carried by promises and microtask callbacks.
#[derive(Clone, Debug, PartialEq)]
pub enum PromiseValue {
    Undefined,
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Array(Vec<PromiseValue>),
    Settled {
        status: SettledStatus,
        value: Box<PromiseValue>,
    },
    Error(String),
}

impl PromiseValue {
    /// Convenience constructor for string values.
    #[inline]
    pub fn string(s: impl Into<String>) -> Self {
        Self::String(s.into())
    }

    /// Convenience constructor for error values.
    #[inline]
    pub fn error(msg: impl Into<String>) -> Self {
        Self::Error(msg.into())
    }
}

/// ECMAScript Promise/A+ internal `[[PromiseState]]`.
#[derive(Clone, Debug, PartialEq)]
pub enum PromiseState {
    Pending,
    Fulfilled(PromiseValue),
    Rejected(PromiseValue),
}

impl PromiseState {
    /// Returns `true` if the promise has not yet settled.
    #[inline]
    pub fn is_pending(&self) -> bool {
        matches!(self, Self::Pending)
    }

    /// Returns the fulfilled value if in `Fulfilled` state.
    #[inline]
    pub fn fulfilled_value(&self) -> Option<&PromiseValue> {
        match self {
            Self::Fulfilled(v) => Some(v),
            _ => None,
        }
    }

    /// Returns the rejection reason if in `Rejected` state.
    #[inline]
    pub fn rejected_reason(&self) -> Option<&PromiseValue> {
        match self {
            Self::Rejected(r) => Some(r),
            _ => None,
        }
    }
}

/// Return value of a `.then` / `.catch` / `.finally` reaction callback.
#[derive(Clone, Debug, PartialEq)]
pub enum ReactionResult {
    /// Fulfill the derived promise with a plain value.
    Value(PromiseValue),
    /// Reject the derived promise with an error/reason.
    Throw(PromiseValue),
    /// Adopt the eventual settlement of another promise (Promise/A+ 2.3.2).
    Promise(PromiseId),
}

/// Callback type for fulfillment / rejection handlers.
pub type ReactionCallback = Box<dyn FnOnce(&mut PromiseRuntime, PromiseValue) -> ReactionResult>;

/// Callback type for `.finally` handlers (receives no value).
pub type FinallyCallback = Box<dyn FnOnce(&mut PromiseRuntime) -> ReactionResult>;

/// Generic host microtask job.
pub type MicrotaskJob = Box<dyn FnOnce(&mut PromiseRuntime)>;

struct Reaction {
    derived: PromiseId,
    on_fulfilled: Option<ReactionCallback>,
    on_rejected: Option<ReactionCallback>,
}

struct PromiseRecord {
    state: PromiseState,
    reactions: Vec<Reaction>,
    is_handled: bool,
}

enum Microtask {
    Job(MicrotaskJob),
    Reaction {
        reaction: Reaction,
        settled_fulfilled: bool,
        value: PromiseValue,
    },
}

/// Strict FIFO queue of pending ECMAScript microtasks.
pub struct MicrotaskQueue {
    queue: VecDeque<Microtask>,
    executed_count: u64,
}

impl Default for MicrotaskQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl MicrotaskQueue {
    /// Creates an empty FIFO microtask queue.
    pub fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            executed_count: 0,
        }
    }

    /// Enqueues a host microtask at the back of the FIFO queue.
    pub fn enqueue(&mut self, job: MicrotaskJob) {
        self.queue.push_back(Microtask::Job(job));
    }

    /// Number of queued microtasks awaiting execution.
    #[inline]
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Returns `true` when no microtasks are pending.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Total number of microtasks executed so far.
    #[inline]
    pub fn executed_count(&self) -> u64 {
        self.executed_count
    }

    fn push_reaction(&mut self, reaction: Reaction, settled_fulfilled: bool, value: PromiseValue) {
        self.queue.push_back(Microtask::Reaction {
            reaction,
            settled_fulfilled,
            value,
        });
    }

    fn pop_front(&mut self) -> Option<Microtask> {
        self.queue.pop_front()
    }
}

/// ECMAScript Promise/A+ runtime and microtask scheduler.
pub struct PromiseRuntime {
    promises: Vec<PromiseRecord>,
    microtasks: MicrotaskQueue,
    unhandled_rejections: Vec<PromiseId>,
    handled_after_rejection: Vec<PromiseId>,
}

impl Default for PromiseRuntime {
    fn default() -> Self {
        Self::new()
    }
}

impl PromiseRuntime {
    /// Creates a new Promise runtime with an empty microtask queue.
    pub fn new() -> Self {
        Self {
            promises: Vec::new(),
            microtasks: MicrotaskQueue::new(),
            unhandled_rejections: Vec::new(),
            handled_after_rejection: Vec::new(),
        }
    }

    /// Allocates a new `Pending` promise and returns its [`PromiseId`].
    pub fn create_pending(&mut self) -> PromiseId {
        let id = PromiseId(self.promises.len() as u64);
        self.promises.push(PromiseRecord {
            state: PromiseState::Pending,
            reactions: Vec::new(),
            is_handled: false,
        });
        id
    }

    /// Returns a reference to the current [`PromiseState`] of `id`.
    pub fn state(&self, id: PromiseId) -> Option<&PromiseState> {
        self.promises.get(id.0 as usize).map(|r| &r.state)
    }

    /// Returns a read-only view of the underlying [`MicrotaskQueue`].
    pub fn microtasks(&self) -> &MicrotaskQueue {
        &self.microtasks
    }

    /// Enqueues an arbitrary FIFO microtask closure.
    pub fn enqueue_microtask(&mut self, job: impl FnOnce(&mut PromiseRuntime) + 'static) {
        self.microtasks.enqueue(Box::new(job));
    }

    /// Transitions `id` from `Pending` to `Fulfilled(value)` and enqueues all
    /// attached reactions onto the FIFO microtask queue.
    ///
    /// Returns `true` if the promise transitioned, or `false` if it was already settled.
    pub fn fulfill(&mut self, id: PromiseId, value: PromiseValue) -> bool {
        let Some(record) = self.promises.get_mut(id.0 as usize) else {
            return false;
        };
        if !record.state.is_pending() {
            return false;
        }
        record.state = PromiseState::Fulfilled(value.clone());
        let reactions = core::mem::take(&mut record.reactions);
        for reaction in reactions {
            self.microtasks.push_reaction(reaction, true, value.clone());
        }
        true
    }

    /// Transitions `id` from `Pending` to `Rejected(reason)` and enqueues all
    /// attached reactions onto the FIFO microtask queue.
    ///
    /// If no reaction is attached, `id` is recorded in [`Self::unhandled_rejections`].
    pub fn reject(&mut self, id: PromiseId, reason: PromiseValue) -> bool {
        let Some(record) = self.promises.get_mut(id.0 as usize) else {
            return false;
        };
        if !record.state.is_pending() {
            return false;
        }
        record.state = PromiseState::Rejected(reason.clone());
        let reactions = core::mem::take(&mut record.reactions);
        let handled = record.is_handled;
        if reactions.is_empty() && !handled {
            self.unhandled_rejections.push(id);
        }
        for reaction in reactions {
            self.microtasks
                .push_reaction(reaction, false, reason.clone());
        }
        true
    }

    /// Resolves `id` with a [`ReactionResult`] (value, throw, or promise adoption).
    pub fn resolve_with(&mut self, id: PromiseId, result: ReactionResult) {
        match result {
            ReactionResult::Value(v) => {
                self.fulfill(id, v);
            }
            ReactionResult::Throw(e) => {
                self.reject(id, e);
            }
            ReactionResult::Promise(target) => {
                if target == id {
                    self.reject(
                        id,
                        PromiseValue::error("TypeError: Chaining cycle detected for promise"),
                    );
                    return;
                }
                let _ = self.then(
                    target,
                    Some(Box::new(move |rt, val| {
                        rt.fulfill(id, val);
                        ReactionResult::Value(PromiseValue::Undefined)
                    })),
                    Some(Box::new(move |rt, reason| {
                        rt.reject(id, reason);
                        ReactionResult::Value(PromiseValue::Undefined)
                    })),
                );
            }
        }
    }

    /// Attaches `.then(on_fulfilled, on_rejected)` to `id`, returning the derived [`PromiseId`].
    pub fn then(
        &mut self,
        id: PromiseId,
        on_fulfilled: Option<ReactionCallback>,
        on_rejected: Option<ReactionCallback>,
    ) -> PromiseId {
        let derived = self.create_pending();
        let reaction = Reaction {
            derived,
            on_fulfilled,
            on_rejected,
        };
        let Some(record) = self.promises.get_mut(id.0 as usize) else {
            return derived;
        };
        let was_handled = record.is_handled;
        record.is_handled = true;

        match record.state.clone() {
            PromiseState::Pending => {
                record.reactions.push(reaction);
            }
            PromiseState::Fulfilled(val) => {
                self.microtasks.push_reaction(reaction, true, val);
            }
            PromiseState::Rejected(reason) => {
                if !was_handled {
                    self.mark_rejection_handled(id);
                }
                self.microtasks.push_reaction(reaction, false, reason);
            }
        }
        derived
    }

    /// Attaches `.catch(on_rejected)` to `id`, returning the derived [`PromiseId`].
    pub fn catch(&mut self, id: PromiseId, on_rejected: ReactionCallback) -> PromiseId {
        self.then(id, None, Some(on_rejected))
    }

    /// Attaches `.finally(on_finally)` to `id`, returning the derived [`PromiseId`].
    ///
    /// Runs `on_finally` on either fulfillment or rejection, propagating the original
    /// value/reason unless `on_finally` throws or returns a rejected promise.
    pub fn finally(&mut self, id: PromiseId, on_finally: FinallyCallback) -> PromiseId {
        let shared = Rc::new(RefCell::new(Some(on_finally)));
        let shared_ok = Rc::clone(&shared);
        let shared_err = shared;

        self.then(
            id,
            Some(Box::new(move |rt, val| {
                let Some(cb) = shared_ok.borrow_mut().take() else {
                    return ReactionResult::Value(val);
                };
                match cb(rt) {
                    ReactionResult::Value(_) => ReactionResult::Value(val),
                    ReactionResult::Throw(err) => ReactionResult::Throw(err),
                    ReactionResult::Promise(cleanup_pid) => {
                        let pass = rt.then(
                            cleanup_pid,
                            Some(Box::new(move |_rt, _| ReactionResult::Value(val))),
                            None,
                        );
                        ReactionResult::Promise(pass)
                    }
                }
            })),
            Some(Box::new(move |rt, reason| {
                let Some(cb) = shared_err.borrow_mut().take() else {
                    return ReactionResult::Throw(reason);
                };
                match cb(rt) {
                    ReactionResult::Value(_) => ReactionResult::Throw(reason),
                    ReactionResult::Throw(err) => ReactionResult::Throw(err),
                    ReactionResult::Promise(cleanup_pid) => {
                        let pass = rt.then(
                            cleanup_pid,
                            Some(Box::new(move |_rt, _| ReactionResult::Throw(reason))),
                            None,
                        );
                        ReactionResult::Promise(pass)
                    }
                }
            })),
        )
    }

    /// Runs a single microtask from the front of the FIFO queue.
    ///
    /// Returns `true` if a microtask was executed, `false` if the queue was empty.
    pub fn run_next_microtask(&mut self) -> bool {
        let Some(task) = self.microtasks.pop_front() else {
            return false;
        };
        self.microtasks.executed_count += 1;
        match task {
            Microtask::Job(job) => job(self),
            Microtask::Reaction {
                reaction,
                settled_fulfilled,
                value,
            } => {
                let Reaction {
                    derived,
                    on_fulfilled,
                    on_rejected,
                } = reaction;
                if settled_fulfilled {
                    match on_fulfilled {
                        Some(cb) => {
                            let res = cb(self, value);
                            self.resolve_with(derived, res);
                        }
                        None => {
                            self.fulfill(derived, value);
                        }
                    }
                } else {
                    match on_rejected {
                        Some(cb) => {
                            let res = cb(self, value);
                            self.resolve_with(derived, res);
                        }
                        None => {
                            self.reject(derived, value);
                        }
                    }
                }
            }
        }
        true
    }

    /// Drains the microtask queue completely in strict FIFO order (including any
    /// new microtasks enqueued during draining).
    ///
    /// Returns the number of microtasks executed during this drain.
    pub fn drain_microtasks(&mut self) -> usize {
        let mut count = 0;
        while self.run_next_microtask() {
            count += 1;
        }
        count
    }

    /// Returns currently tracked unhandled rejected [`PromiseId`]s.
    pub fn unhandled_rejections(&self) -> &[PromiseId] {
        &self.unhandled_rejections
    }

    /// Returns rejected [`PromiseId`]s that initially had no handler but later had
    /// one attached (`rejectionhandled` event candidates).
    pub fn handled_after_rejection(&self) -> &[PromiseId] {
        &self.handled_after_rejection
    }

    /// Takes and clears the list of unhandled rejections at a microtask checkpoint.
    pub fn take_unhandled_rejections(&mut self) -> Vec<PromiseId> {
        core::mem::take(&mut self.unhandled_rejections)
    }

    fn mark_rejection_handled(&mut self, id: PromiseId) {
        if let Some(pos) = self.unhandled_rejections.iter().position(|&p| p == id) {
            self.unhandled_rejections.remove(pos);
            self.handled_after_rejection.push(id);
        }
    }
}

/// Static ECMAScript `Promise` constructor & combinator helpers.
pub struct Promise;

impl Promise {
    /// Creates an already-fulfilled promise (`Promise.resolve(value)`).
    pub fn resolve(rt: &mut PromiseRuntime, value: PromiseValue) -> PromiseId {
        let id = rt.create_pending();
        rt.fulfill(id, value);
        id
    }

    /// Creates an already-rejected promise (`Promise.reject(reason)`).
    pub fn reject(rt: &mut PromiseRuntime, reason: PromiseValue) -> PromiseId {
        let id = rt.create_pending();
        rt.reject(id, reason);
        id
    }

    /// `Promise.all(promises)`: fulfills with `PromiseValue::Array` of values in input
    /// order once all inputs fulfill, or rejects immediately with the first rejection.
    pub fn all(rt: &mut PromiseRuntime, promises: &[PromiseId]) -> PromiseId {
        if promises.is_empty() {
            return Self::resolve(rt, PromiseValue::Array(Vec::new()));
        }
        let result_id = rt.create_pending();
        struct AllState {
            remaining: usize,
            results: Vec<Option<PromiseValue>>,
            settled: bool,
        }
        let state = Rc::new(RefCell::new(AllState {
            remaining: promises.len(),
            results: vec![None; promises.len()],
            settled: false,
        }));

        for (idx, &pid) in promises.iter().enumerate() {
            let st_ok = Rc::clone(&state);
            let st_err = Rc::clone(&state);
            rt.then(
                pid,
                Some(Box::new(move |rt, val| {
                    let mut st = st_ok.borrow_mut();
                    if st.settled {
                        return ReactionResult::Value(PromiseValue::Undefined);
                    }
                    st.results[idx] = Some(val);
                    st.remaining -= 1;
                    if st.remaining == 0 {
                        st.settled = true;
                        let collected: Vec<PromiseValue> = st
                            .results
                            .iter_mut()
                            .map(|slot| slot.take().unwrap_or(PromiseValue::Undefined))
                            .collect();
                        drop(st);
                        rt.fulfill(result_id, PromiseValue::Array(collected));
                    }
                    ReactionResult::Value(PromiseValue::Undefined)
                })),
                Some(Box::new(move |rt, reason| {
                    let mut st = st_err.borrow_mut();
                    if !st.settled {
                        st.settled = true;
                        drop(st);
                        rt.reject(result_id, reason);
                    }
                    ReactionResult::Value(PromiseValue::Undefined)
                })),
            );
        }
        result_id
    }

    /// `Promise.race(promises)`: settles with the first input promise to settle
    /// (whether fulfilled or rejected). An empty slice returns a forever-pending promise.
    pub fn race(rt: &mut PromiseRuntime, promises: &[PromiseId]) -> PromiseId {
        let result_id = rt.create_pending();
        for &pid in promises {
            rt.then(
                pid,
                Some(Box::new(move |rt, val| {
                    rt.fulfill(result_id, val);
                    ReactionResult::Value(PromiseValue::Undefined)
                })),
                Some(Box::new(move |rt, reason| {
                    rt.reject(result_id, reason);
                    ReactionResult::Value(PromiseValue::Undefined)
                })),
            );
        }
        result_id
    }

    /// `Promise.allSettled(promises)`: always fulfills with `PromiseValue::Array` of
    /// `PromiseValue::Settled { status, value }` once every input promise has settled.
    pub fn all_settled(rt: &mut PromiseRuntime, promises: &[PromiseId]) -> PromiseId {
        if promises.is_empty() {
            return Self::resolve(rt, PromiseValue::Array(Vec::new()));
        }
        let result_id = rt.create_pending();
        struct AllSettledState {
            remaining: usize,
            results: Vec<Option<PromiseValue>>,
        }
        let state = Rc::new(RefCell::new(AllSettledState {
            remaining: promises.len(),
            results: vec![None; promises.len()],
        }));

        for (idx, &pid) in promises.iter().enumerate() {
            let st_ok = Rc::clone(&state);
            let st_err = Rc::clone(&state);
            rt.then(
                pid,
                Some(Box::new(move |rt, val| {
                    let mut st = st_ok.borrow_mut();
                    st.results[idx] = Some(PromiseValue::Settled {
                        status: SettledStatus::Fulfilled,
                        value: Box::new(val),
                    });
                    st.remaining -= 1;
                    if st.remaining == 0 {
                        let collected: Vec<PromiseValue> = st
                            .results
                            .iter_mut()
                            .map(|slot| slot.take().unwrap_or(PromiseValue::Undefined))
                            .collect();
                        drop(st);
                        rt.fulfill(result_id, PromiseValue::Array(collected));
                    }
                    ReactionResult::Value(PromiseValue::Undefined)
                })),
                Some(Box::new(move |rt, reason| {
                    let mut st = st_err.borrow_mut();
                    st.results[idx] = Some(PromiseValue::Settled {
                        status: SettledStatus::Rejected,
                        value: Box::new(reason),
                    });
                    st.remaining -= 1;
                    if st.remaining == 0 {
                        let collected: Vec<PromiseValue> = st
                            .results
                            .iter_mut()
                            .map(|slot| slot.take().unwrap_or(PromiseValue::Undefined))
                            .collect();
                        drop(st);
                        rt.fulfill(result_id, PromiseValue::Array(collected));
                    }
                    ReactionResult::Value(PromiseValue::Undefined)
                })),
            );
        }
        result_id
    }
}

// ---------------------------------------------------------------------------
// Async / Await state-machine suspender (`AsyncTaskRunner`)
// ---------------------------------------------------------------------------

/// Step outcome returned by an `async` state-machine function.
#[derive(Clone, Debug, PartialEq)]
pub enum AsyncPoll {
    /// Suspend at `await promise`, resuming at `next_state` in a microtask once `promise` settles.
    Await {
        promise: PromiseId,
        next_state: usize,
    },
    /// Complete the `async` function by fulfilling its returned promise.
    Return(PromiseValue),
    /// Complete the `async` function by rejecting its returned promise.
    Throw(PromiseValue),
}

type AsyncStepFn =
    Box<dyn FnMut(&mut PromiseRuntime, usize, Result<PromiseValue, PromiseValue>) -> AsyncPoll>;

/// Drives ECMAScript `async`/`await` resumable state machines over [`PromiseRuntime`].
///
/// Mirrors ECMAScript `AsyncFunctionStart`:
/// - State `0` runs synchronously up to the first `AsyncPoll::Await`.
/// - Each `await` suspends and resumes in a FIFO microtask tick once the awaited
///   promise settles (receiving `Ok(val)` on fulfillment or `Err(reason)` on rejection,
///   enabling `try`/`catch` around `await`).
/// - Returning or throwing settles the outer promise returned by [`Self::spawn`].
pub struct AsyncTaskRunner;

impl AsyncTaskRunner {
    /// Starts an `async` state machine, executing its synchronous preamble immediately
    /// and returning the [`PromiseId`] representing the async function's completion.
    pub fn spawn<F>(rt: &mut PromiseRuntime, step_fn: F) -> PromiseId
    where
        F: FnMut(&mut PromiseRuntime, usize, Result<PromiseValue, PromiseValue>) -> AsyncPoll
            + 'static,
    {
        let result_id = rt.create_pending();
        let task: Rc<RefCell<Option<AsyncStepFn>>> = Rc::new(RefCell::new(Some(Box::new(step_fn))));
        Self::step(rt, result_id, task, 0, Ok(PromiseValue::Undefined));
        result_id
    }

    fn step(
        rt: &mut PromiseRuntime,
        result_id: PromiseId,
        task: Rc<RefCell<Option<AsyncStepFn>>>,
        state: usize,
        input: Result<PromiseValue, PromiseValue>,
    ) {
        // Temporarily take the closure out of the RefCell so it can freely call
        // `PromiseRuntime` methods without causing a double-borrow.
        let Some(mut func) = task.borrow_mut().take() else {
            return;
        };
        let poll = func(rt, state, input);
        match poll {
            AsyncPoll::Return(val) => {
                rt.fulfill(result_id, val);
            }
            AsyncPoll::Throw(err) => {
                rt.reject(result_id, err);
            }
            AsyncPoll::Await {
                promise,
                next_state,
            } => {
                // Put the state machine back and suspend until `promise` settles.
                *task.borrow_mut() = Some(func);
                let task_ok = Rc::clone(&task);
                let task_err = task;
                rt.then(
                    promise,
                    Some(Box::new(move |rt, val| {
                        Self::step(rt, result_id, task_ok, next_state, Ok(val));
                        ReactionResult::Value(PromiseValue::Undefined)
                    })),
                    Some(Box::new(move |rt, reason| {
                        Self::step(rt, result_id, task_err, next_state, Err(reason));
                        ReactionResult::Value(PromiseValue::Undefined)
                    })),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn promise_then_catch_finally_chaining_and_fifo_order() {
        let mut rt = PromiseRuntime::new();
        let log: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));

        let p0 = Promise::resolve(&mut rt, PromiseValue::Int(10));
        let log1 = Rc::clone(&log);
        let p1 = rt.then(
            p0,
            Some(Box::new(move |_rt, val| {
                log1.borrow_mut().push("then1");
                match val {
                    PromiseValue::Int(n) => ReactionResult::Value(PromiseValue::Int(n * 2)),
                    _ => ReactionResult::Throw(PromiseValue::error("unexpected")),
                }
            })),
            None,
        );
        let log2 = Rc::clone(&log);
        let p2 = rt.then(
            p1,
            Some(Box::new(move |_rt, val| {
                log2.borrow_mut().push("then2-throw");
                assert_eq!(val, PromiseValue::Int(20));
                ReactionResult::Throw(PromiseValue::error("boom"))
            })),
            None,
        );
        let log3 = Rc::clone(&log);
        let p3 = rt.catch(
            p2,
            Box::new(move |_rt, reason| {
                log3.borrow_mut().push("catch");
                assert_eq!(reason, PromiseValue::error("boom"));
                ReactionResult::Value(PromiseValue::Int(99))
            }),
        );
        let log4 = Rc::clone(&log);
        let p4 = rt.finally(
            p3,
            Box::new(move |_rt| {
                log4.borrow_mut().push("finally");
                ReactionResult::Value(PromiseValue::string("ignored-by-finally"))
            }),
        );

        // Nothing runs synchronously before microtask drain.
        assert!(log.borrow().is_empty());
        assert_eq!(rt.state(p4), Some(&PromiseState::Pending));

        rt.drain_microtasks();

        assert_eq!(*log.borrow(), vec!["then1", "then2-throw", "catch", "finally"]);
        // `.finally` preserves the upstream fulfillment value (99), ignoring its own return value.
        assert_eq!(rt.state(p4), Some(&PromiseState::Fulfilled(PromiseValue::Int(99))));
        assert!(rt.unhandled_rejections().is_empty());
    }

    #[test]
    fn promise_all_race_and_all_settled() {
        let mut rt = PromiseRuntime::new();

        // Promise.all fulfills in input order even when promises resolve out-of-order.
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

        // Promise.all rejects with the first rejection reason.
        let x = rt.create_pending();
        let y = rt.create_pending();
        let all_err = Promise::all(&mut rt, &[x, y]);
        rt.reject(y, PromiseValue::error("second-failed"));
        rt.fulfill(x, PromiseValue::Int(10));
        rt.drain_microtasks();
        assert_eq!(
            rt.state(all_err),
            Some(&PromiseState::Rejected(PromiseValue::error("second-failed")))
        );

        // Promise.race settles with whichever promise settles first.
        let r1 = rt.create_pending();
        let r2 = rt.create_pending();
        let raced = Promise::race(&mut rt, &[r1, r2]);
        rt.fulfill(r2, PromiseValue::string("winner"));
        rt.reject(r1, PromiseValue::error("too-late"));
        rt.drain_microtasks();
        assert_eq!(
            rt.state(raced),
            Some(&PromiseState::Fulfilled(PromiseValue::string("winner")))
        );

        // Promise.allSettled collects both fulfilled and rejected outcomes.
        let s1 = Promise::resolve(&mut rt, PromiseValue::Int(7));
        let s2 = Promise::reject(&mut rt, PromiseValue::error("nope"));
        let settled = Promise::all_settled(&mut rt, &[s1, s2]);
        rt.drain_microtasks();
        assert_eq!(
            rt.state(settled),
            Some(&PromiseState::Fulfilled(PromiseValue::Array(vec![
                PromiseValue::Settled {
                    status: SettledStatus::Fulfilled,
                    value: Box::new(PromiseValue::Int(7)),
                },
                PromiseValue::Settled {
                    status: SettledStatus::Rejected,
                    value: Box::new(PromiseValue::error("nope")),
                },
            ])))
        );
    }

    #[test]
    fn unhandled_rejection_tracking_and_late_handling() {
        let mut rt = PromiseRuntime::new();

        let p_unhandled = Promise::reject(&mut rt, PromiseValue::error("dropped"));
        let p_late = Promise::reject(&mut rt, PromiseValue::error("caught-later"));

        assert_eq!(rt.unhandled_rejections(), &[p_unhandled, p_late]);

        // Attaching `.catch` later clears `p_late` from unhandled_rejections and logs it
        // in `handled_after_rejection`.
        let recovered = rt.catch(
            p_late,
            Box::new(|_rt, _| ReactionResult::Value(PromiseValue::Bool(true))),
        );
        rt.drain_microtasks();

        assert_eq!(rt.state(recovered), Some(&PromiseState::Fulfilled(PromiseValue::Bool(true))));
        assert_eq!(rt.unhandled_rejections(), &[p_unhandled]);
        assert_eq!(rt.handled_after_rejection(), &[p_late]);

        let taken = rt.take_unhandled_rejections();
        assert_eq!(taken, vec![p_unhandled]);
        assert!(rt.unhandled_rejections().is_empty());
    }

    #[test]
    fn promise_adoption_and_cycle_detection() {
        let mut rt = PromiseRuntime::new();

        // Adopting a pending inner promise.
        let inner = rt.create_pending();
        let outer = Promise::resolve(&mut rt, PromiseValue::Undefined);
        let chained = rt.then(
            outer,
            Some(Box::new(move |_rt, _| ReactionResult::Promise(inner))),
            None,
        );
        rt.drain_microtasks();
        assert_eq!(rt.state(chained), Some(&PromiseState::Pending));

        rt.fulfill(inner, PromiseValue::string("adopted"));
        rt.drain_microtasks();
        assert_eq!(
            rt.state(chained),
            Some(&PromiseState::Fulfilled(PromiseValue::string("adopted")))
        );

        // Self-resolution cycle triggers TypeError rejection.
        let self_p = rt.create_pending();
        rt.resolve_with(self_p, ReactionResult::Promise(self_p));
        assert!(matches!(
            rt.state(self_p),
            Some(PromiseState::Rejected(PromiseValue::Error(_)))
        ));
    }

    #[test]
    fn async_await_microtask_ordering_and_try_catch() {
        let mut rt = PromiseRuntime::new();
        let trace: Rc<RefCell<Vec<&'static str>>> = Rc::new(RefCell::new(Vec::new()));

        let trace_async = Rc::clone(&trace);
        let async_promise = AsyncTaskRunner::spawn(&mut rt, move |rt, state, input| match state {
            0 => {
                // Synchronous preamble runs immediately before spawn returns.
                trace_async.borrow_mut().push("async-start");
                let p = Promise::resolve(rt, PromiseValue::Int(21));
                AsyncPoll::Await {
                    promise: p,
                    next_state: 1,
                }
            }
            1 => {
                trace_async.borrow_mut().push("async-after-await1");
                let v = match input {
                    Ok(PromiseValue::Int(n)) => n,
                    _ => unreachable!(),
                };
                assert_eq!(v, 21);
                // Await a rejected promise and catch it in state 2.
                let bad = Promise::reject(rt, PromiseValue::error("net-fail"));
                AsyncPoll::Await {
                    promise: bad,
                    next_state: 2,
                }
            }
            2 => {
                trace_async.borrow_mut().push("async-caught-await2");
                assert_eq!(input, Err(PromiseValue::error("net-fail")));
                AsyncPoll::Return(PromiseValue::Int(42))
            }
            _ => unreachable!(),
        });

        // Synchronous code after spawning the async function runs before any `await` resumes.
        trace.borrow_mut().push("sync-after-spawn");

        let trace_micro = Rc::clone(&trace);
        rt.enqueue_microtask(move |_rt| {
            trace_micro.borrow_mut().push("peer-microtask");
        });

        rt.drain_microtasks();

        assert_eq!(
            *trace.borrow(),
            vec![
                "async-start",
                "sync-after-spawn",
                "async-after-await1",
                "peer-microtask",
                "async-caught-await2",
            ]
        );
        assert_eq!(
            rt.state(async_promise),
            Some(&PromiseState::Fulfilled(PromiseValue::Int(42)))
        );
        assert!(rt.unhandled_rejections().is_empty());
    }
}
