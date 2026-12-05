// SPDX-License-Identifier: GPL-3.0-only
//! The kernel's program rules (crates/sex-program-rules: which private pages a retiring
//! run gives back, which a successor restores, Denim loans, activation and lifecycle
//! grants), fed arbitrary page tables and grants. Checks the promises written on them:
//! every check comes before the first change, no page is handed off twice, a granted
//! right is exactly the one asked for, and a page Denim takes comes back as the same
//! kind of page.
#![no_main]
use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use sex_pdx::denim;
use sex_program_rules::app_resource_state as r;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Arbitrary, Debug, Clone, Copy)]
struct Page { va: u64, leaf: u64, expected: u64, now: u64, small: bool }

#[derive(Arbitrary, Debug)]
struct Input {
    pages: Vec<Page>,
    loan_leaf: u64, writable: bool, target: u32, pkey: u8, frame: u64,
    lg: (u32, u32, u32, u8, u8), ask: (u32, u32, u32, u8),
    ag: (u32, u32, u32, u32, u32, u32, u32), call: (u32, u32, u32, u32, u32), old: (u32, u32), new: (u32, u32),
}

fn page(p: &Page) -> r::PrivatePage {
    // Small values make collisions (and so the distinctness rules) reachable.
    if p.small { r::PrivatePage { va: (p.va % 8) << 12, leaf: p.leaf % 8, expected: (p.expected % 8) << 12 | (p.expected >> 61) | 5 } }
    else { r::PrivatePage { va: p.va, leaf: p.leaf, expected: p.expected } }
}

fuzz_target!(|inp: Input| {
    let pages: Vec<r::PrivatePage> = inp.pages.iter().take(64).map(page).collect();
    let table: BTreeMap<u64, u64> = inp.pages.iter().take(64).zip(&pages).map(|(p, q)| (q.leaf, if p.small { q.expected ^ (p.now & 0x60) } else { p.now })).collect();
    let read = |leaf: u64| *table.get(&leaf).unwrap_or(&0);

    // Retire: nothing is cleared unless every page passed; each leaf cleared once.
    let (mut cleared, mut flushed) = (Vec::new(), Vec::new());
    let res = r::retire_private_pages(&pages, read, |l| cleared.push(l), |v| flushed.push(v));
    match res {
        Err(_) => assert!(cleared.is_empty() && flushed.is_empty(), "retire changed pages and then failed"),
        Ok(n) => {
            assert_eq!(n, pages.len());
            assert_eq!(cleared.iter().collect::<BTreeSet<_>>().len(), n, "a leaf was cleared twice");
            assert!(r::distinct(&pages));
            for p in &pages { assert!(p.va != 0 && p.va % 4096 == 0 && p.leaf != 0); }
        }
    }
    // Restore: only into empty leaves, only present pages, all checks first.
    let mut wrote = Vec::new();
    match r::restore_reserved_pages(&pages, read, |l, v| wrote.push((l, v)), |_| {}) {
        Err(_) => assert!(wrote.is_empty(), "restore wrote and then failed"),
        Ok(_) => for (l, v) in &wrote { assert_eq!(read(*l), 0); assert_eq!(v & 5, 5); },
    }
    // Loans hand out only the frame that was lent, present, writable if asked.
    if let Some(p) = pages.first() {
        match r::loan(p, inp.loan_leaf, inp.writable) {
            r::Loan::Frame(f) => {
                assert!(!denim::is_out(inp.loan_leaf) && !denim::is_out(p.expected));
                assert!(inp.loan_leaf & 1 == 1 && (!inp.writable || inp.loan_leaf & 2 == 2));
                assert_eq!(f, p.expected & r::PHYSICAL_MASK);
            }
            r::Loan::Out => assert!(denim::is_out(inp.loan_leaf) || denim::is_out(p.expected)),
            r::Loan::Refused => {}
        }
        // Denim out and back in: the page comes back as heap data on the same key.
        let pkey = inp.pkey % 16;
        let mut q = *p;
        let mut swapped = None;
        if let Ok(frame) = r::take_out(&mut q, inp.target, pkey, inp.loan_leaf, |a, b| { swapped = Some((a, b)); true }) {
            assert!(denim::heap_data(inp.loan_leaf, pkey));
            assert_eq!(swapped, Some((inp.loan_leaf, denim::out_marker(inp.target))));
            assert_eq!(q.expected, denim::out_marker(inp.target));
            assert_eq!(frame, p.expected & r::PHYSICAL_MASK);
            let back = inp.frame & r::PHYSICAL_MASK;
            let marker = q.expected;
            if let Ok(leaf) = r::bring_in(&mut q, inp.target, pkey, marker, back) {
                assert!(denim::heap_data(leaf, pkey), "a page came back as something else: {leaf:#x}");
                assert_eq!(leaf & r::PHYSICAL_MASK, back);
                assert!(back != 0);
            }
        }
    }
    // Lifecycle grants: exactly the holder, target and task named, and the right asked.
    let g = r::LifecycleGrant { target_pd: inp.lg.0, task_id: inp.lg.1, holder_pd: inp.lg.2, rights: inp.lg.3, ack_bit: inp.lg.4 };
    if g.authorize(inp.ask.2, inp.ask.0, inp.ask.1, inp.ask.3).is_ok() {
        assert!(g.holder_pd == inp.ask.2 && g.target_pd == inp.ask.0 && g.task_id == inp.ask.1 && g.rights & inp.ask.3 == inp.ask.3);
        if inp.ask.3 == r::ACK { assert!(g.ack_bit.is_power_of_two() && g.ack_bit & !r::REQUIRED == 0); }
    }
    // Activation: one step of one app's lineage, three distinct parties.
    let a = r::ActivationGrant { image_source: None, holder: inp.ag.0, logical_app: inp.ag.1, incarnation: inp.ag.2, predecessor: inp.ag.3, predecessor_task: inp.ag.4, successor: inp.ag.5, successor_task: inp.ag.6 };
    let (old, new) = (r::Incarnation { logical_app: inp.old.0, number: inp.old.1 }, r::Incarnation { logical_app: inp.new.0, number: inp.new.1 });
    if a.authorize(inp.call.0, inp.call.1, inp.call.2, inp.call.3, inp.call.4, old, new).is_ok() {
        let (h, p, pt, s, st) = inp.call;
        assert!(h != 0 && p != 0 && s != 0 && h != p && h != s && p != s && pt != st && pt != 0 && st != 0);
        assert_eq!(old.next(), Some(new));
        assert!(new.number >= 2 && new.logical_app == a.logical_app && s != a.logical_app);
    }
    let _ = r::Incarnation { logical_app: inp.target, number: inp.frame as u32 }.next();
});
