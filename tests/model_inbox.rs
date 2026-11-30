// SPDX-License-Identifier: GPL-3.0-only
//! Model-based property test of a domain's inbox (kernel pass 2, K1e). Random
//! post/settle/refund/answer/take/tell/clear sequences run against the real
//! kernel/src/ipc_v2/inbox.rs and a plain reference built from queues and a map.
//! Every answer must match, and so must what is left at the end.
//! Run: cargo test --manifest-path fuzz/models/Cargo.toml --test model_inbox
use proptest::prelude::*;
use std::collections::{BTreeMap, VecDeque};

#[path = "../kernel/src/ipc_v2/inbox.rs"]
#[allow(dead_code)]
mod inbox;
use inbox::{Event, Inbox, CALLERS, MESSAGES, REPLIES};

#[derive(Clone, Debug)]
enum Op { Post(u32, bool), Settle(u32), Refund(u32), Answer(u32), Take, TakeMessage, Tell(u32), Clear }

#[derive(Default)]
struct Model { messages: VecDeque<Event>, replies: VecDeque<Event>, owed: BTreeMap<u32, u64> }

impl Model {
    fn owes(&self) -> usize { self.owed.values().filter(|n| **n != 0).count() }
    fn post(&mut self, event: Event, caller: u32, open: bool) -> bool {
        if !open || self.messages.len() == MESSAGES { return false; }
        if caller != 0 {
            // Only callers still owed an answer hold an entry.
            if self.owed.get(&caller).copied().unwrap_or(0) == 0 && self.owes() == CALLERS { return false; }
            *self.owed.entry(caller).or_default() += 1;
        }
        self.messages.push_back(event);
        true
    }
    fn settle(&mut self, caller: u32) -> bool {
        match self.owed.get_mut(&caller) { Some(n) if *n != 0 => { *n -= 1; true } _ => false }
    }
}

/// Callers mostly from a small pool (so they repeat), sometimes from one wider than
/// the table (so it fills), plus the kernel (0) and ids that share a home entry.
fn caller(wide: u32) -> impl Strategy<Value = u32> {
    prop_oneof![
        8 => 1u32..24,
        4 => 1u32..wide,
        1 => Just(0u32),
        2 => (0u32..16).prop_map(|k| 5 + k * CALLERS as u32),
    ]
}

fn op(wide: u32) -> impl Strategy<Value = Op> {
    prop_oneof![
        8 => (caller(wide), prop::bool::weighted(0.95)).prop_map(|(c, open)| Op::Post(c, open)),
        4 => caller(wide).prop_map(Op::Settle),
        1 => (1u32..24).prop_map(Op::Refund),
        4 => (1u32..24).prop_map(Op::Answer),
        5 => Just(Op::Take),
        2 => Just(Op::TakeMessage),
        1 => (0u32..24).prop_map(Op::Tell),
        1 => Just(Op::Clear),
    ]
}

fn run(ops: &[Op]) -> Result<(), TestCaseError> {
    let real = Box::new(Inbox::new());
    let mut model = Model::default();
    for (step, op) in ops.iter().enumerate() {
        let stamp = step as u64 + 2;
        match *op {
            Op::Post(c, open) => {
                let event = [stamp, c as u64, 1, 2, 3, 4];
                prop_assert_eq!(real.post(event, c, || open), model.post(event, c, open), "step {} {:?}", step, op);
            }
            // An answer that is delivered: spent, then its entry released.
            Op::Settle(c) => { let spent = real.settle(c); if spent { real.sent(c); } prop_assert_eq!(spent, model.settle(c), "step {} {:?}", step, op) },
            // The kernel refunds only what it just settled.
            Op::Refund(c) => if model.settle(c) { prop_assert!(real.settle(c)); real.refund(c); *model.owed.get_mut(&c).unwrap() += 1; },
            Op::Answer(from) => {
                let event = [1, from as u64, stamp, 0, 0, 9];
                let room = model.replies.len() < REPLIES;
                if room { model.replies.push_back(event); }
                prop_assert_eq!(real.answer(event), room, "step {} {:?}", step, op);
            }
            Op::Take => prop_assert_eq!(real.take(), model.replies.pop_front().or_else(|| model.messages.pop_front()), "step {} {:?}", step, op),
            Op::TakeMessage => prop_assert_eq!(real.take_message(), model.messages.pop_front(), "step {} {:?}", step, op),
            // Everyone owed is told once; a pass stopped at `refuse` leaves that caller
            // owed and never asks an accepted one again.
            Op::Tell(refuse) => {
                let mut told = Vec::new();
                let done = real.try_tell(|c| { if c == refuse { return false; } told.push(c); true });
                for c in &told { prop_assert!(model.owed.get(c).is_some_and(|n| *n != 0), "told {} which is owed nothing", c); model.owed.insert(*c, 0); }
                let mut sorted = told.clone(); sorted.sort(); sorted.dedup();
                prop_assert_eq!(sorted.len(), told.len(), "a caller told twice in one pass");
                let refused_owed = model.owed.get(&refuse).is_some_and(|n| *n != 0);
                prop_assert_eq!(done.is_some(), !refused_owed, "step {} {:?}", step, op);
                if done.is_some() { prop_assert_eq!(model.owes(), 0); }
            }
            Op::Clear => {
                prop_assert_eq!(real.clear(), (model.messages.len(), model.replies.len()));
                model = Model::default();
            }
        }
        prop_assert_eq!(real.queued(), model.messages.len(), "step {} {:?}", step, op);
        prop_assert_eq!(real.waiting(), model.messages.len() + model.replies.len(), "step {} {:?}", step, op);
    }
    // What is owed at the end is exactly what the reference says, caller by caller.
    for (&c, &n) in &model.owed {
        for _ in 0..n { prop_assert!(real.settle(c)); }
        prop_assert!(!real.settle(c));
    }
    while let Some(event) = model.replies.pop_front().or_else(|| model.messages.pop_front()) { prop_assert_eq!(real.take(), Some(event)); }
    prop_assert_eq!(real.take(), None);
    Ok(())
}

proptest! {
    #[test]
    fn matches_the_reference_with_few_callers(ops in proptest::collection::vec(op(40), 0..600)) { run(&ops)?; }

    #[test]
    fn matches_the_reference_when_the_caller_table_fills(ops in proptest::collection::vec(op(600), 0..1500)) { run(&ops)?; }

    /// An answer can never be spent on anyone but a caller with an accepted call.
    #[test]
    fn no_answer_without_an_accepted_call(calls in proptest::collection::vec((caller(600), any::<bool>()), 0..200), probe in caller(600)) {
        let real = Box::new(Inbox::new());
        let mut accepted = std::collections::BTreeSet::new();
        for (c, open) in calls { if real.post([2, c as u64, 0, 0, 0, 0], c, || open) && c != 0 { accepted.insert(c); } }
        if !accepted.contains(&probe) { prop_assert!(!real.settle(probe)); }
    }
}
