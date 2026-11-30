//! Host tests of a domain's inbox (kernel/src/ipc_v2/inbox.rs): what is queued, in
//! which order it leaves, and which answers are owed.
#[path = "../kernel/src/ipc_v2/inbox.rs"]
mod inbox;

use inbox::{Inbox, CALLERS, MESSAGES, REPLIES};

fn boxed() -> Box<Inbox> { Box::new(Inbox::new()) }
fn request(kind: u64, from: u32) -> [u64; 6] { [kind, from as u64, 10, 20, 30, 900 + from as u64] }
fn answer(from: u32, value: u64) -> [u64; 6] { [1, from as u64, value, 0, 0, 700 + from as u64] }
/// One answer to `caller`, spent and delivered, as `mailbox::reply` does it.
fn answered(inbox: &Inbox, caller: u32) -> bool { let spent = inbox.settle(caller); if spent { inbox.sent(caller); } spent }

#[test]
fn a_domain_id_without_a_call_is_owed_nothing() {
    let inbox = boxed();
    for target in [0, 1, 7, 13, 1023, u32::MAX] { assert!(!inbox.settle(target)); }
}

#[test]
fn each_accepted_call_permits_exactly_one_answer_to_its_caller() {
    let inbox = boxed();
    for caller in [15, 15, 9] { assert!(inbox.post(request(0x40, caller), caller, || true)); }
    assert!(!inbox.settle(12), "another domain gains nothing");
    assert!(inbox.settle(15));
    assert!(inbox.settle(15));
    assert!(!inbox.settle(15), "a third answer has no call");
    assert!(inbox.settle(9));
    assert!(!inbox.settle(9));
}

#[test]
fn the_kernels_own_events_are_owed_no_answer() {
    let inbox = boxed();
    assert!(inbox.post(request(0x77, 0), 0, || true));
    assert!(!inbox.settle(0));
    assert_eq!(inbox.take(), Some(request(0x77, 0)));
}

#[test]
fn a_refused_call_is_neither_queued_nor_owed() {
    let inbox = boxed();
    // The receiver is down: asked under the lock, before anything is recorded.
    assert!(!inbox.post(request(0x40, 15), 15, || false));
    assert!(!inbox.settle(15));
    assert_eq!((inbox.waiting(), inbox.take()), (0, None));
    // A full queue refuses without dropping, and the refused call is not owed.
    for i in 0..MESSAGES { assert!(inbox.post(request(0x100 + i as u64, 3), 3, || true)); }
    assert!(!inbox.post(request(0x999, 9), 9, || true));
    assert!(!inbox.settle(9));
    assert_eq!(inbox.queued(), MESSAGES);
    for i in 0..MESSAGES { assert_eq!(inbox.take(), Some(request(0x100 + i as u64, 3))); }
    assert_eq!(inbox.take(), None);
    for _ in 0..MESSAGES { assert!(inbox.settle(3)); }
    assert!(!inbox.settle(3));
}

#[test]
fn callers_up_to_the_table_size_keep_independent_answers_and_one_more_is_refused() {
    let inbox = boxed();
    for caller in 1..=CALLERS as u32 { assert!(inbox.post(request(0x40, caller * 7), caller * 7, || true)); }
    assert!(!inbox.post(request(0x40, 9000), 9000, || true), "every entry owes someone: refused before it is queued");
    assert_eq!(inbox.queued(), CALLERS);
    assert!(inbox.post(request(0x40, 7), 7, || true), "a caller already owed is never refused for want of an entry");
    assert!(inbox.settle(7));
    for caller in (1..=CALLERS as u32).rev() {
        assert!(inbox.settle(caller * 7));
        assert!(!inbox.settle(caller * 7));
    }
}

#[test]
fn an_answered_callers_entry_is_free_for_the_next_caller() {
    // The old reply table kept an entry until its owner restarted, so a domain could
    // be called by at most CALLERS distinct domains per run. Here only callers still
    // owed an answer hold an entry.
    let inbox = boxed();
    for caller in 1..=4 * CALLERS as u32 {
        assert!(inbox.post(request(0x40, caller), caller, || true));
        assert_eq!(inbox.take(), Some(request(0x40, caller)));
        assert!(answered(&inbox, caller));
        assert!(!inbox.settle(caller));
    }
    // Callers that share a home entry keep separate counts.
    let (a, b) = (5, 5 + CALLERS as u32);
    for caller in [a, b, b] { assert!(inbox.post(request(0x40, caller), caller, || true)); }
    assert!(inbox.settle(a) && !inbox.settle(a));
    assert!(inbox.settle(b) && inbox.settle(b) && !inbox.settle(b));
}

#[test]
fn an_answer_on_its_way_keeps_its_callers_entry() {
    // Every entry is taken, and one caller's last answer is spent but not yet
    // delivered. A new caller is refused rather than given that entry, so an answer
    // that finds no room is owed again and can still be sent.
    let inbox = boxed();
    for caller in 1..=CALLERS as u32 { assert!(inbox.post(request(0x40, caller), caller, || true)); }
    assert!(inbox.settle(5));
    assert!(!inbox.post(request(0x40, 9000), 9000, || true), "the entry is still caller 5's");
    inbox.refund(5);
    assert!(inbox.settle(5), "owed again");
    inbox.sent(5);
    assert!(!inbox.settle(5));
    assert!(inbox.take().is_some());
    assert!(inbox.post(request(0x40, 9000), 9000, || true), "delivered: the entry is free");
    // A delivery or refund that follows no spent answer changes nothing.
    inbox.sent(5); inbox.refund(5); inbox.sent(7777); inbox.refund(7777);
    assert!(!inbox.settle(5) && !inbox.settle(7777));
    // Nor does one that arrives after the owner's run ended.
    assert!(inbox.settle(9000));
    inbox.clear();
    inbox.refund(9000);
    assert!(!inbox.settle(9000));
}

#[test]
fn many_calls_from_one_caller_all_remain_answerable() {
    let inbox = boxed();
    for round in 0..400 {
        for _ in 0..MESSAGES { assert!(inbox.post(request(0x40, 3), 3, || true)); }
        for _ in 0..MESSAGES { assert!(inbox.take().is_some()); }
        let _ = round;
    }
    for _ in 0..400 * MESSAGES { assert!(inbox.settle(3)); }
    assert!(!inbox.settle(3));
}

#[test]
fn a_refunded_answer_is_owed_again_once() {
    let inbox = boxed();
    assert!(inbox.post(request(0x40, 15), 15, || true));
    assert!(inbox.settle(15));
    inbox.refund(15);
    assert!(inbox.settle(15));
    assert!(!inbox.settle(15));
}

#[test]
fn answers_leave_ahead_of_requests_and_each_kind_in_order() {
    let inbox = boxed();
    assert!(inbox.post(request(0x40, 3), 3, || true));
    assert!(inbox.answer(answer(8, 0x100)));
    assert!(inbox.post(request(0x41, 4), 4, || true));
    assert!(inbox.answer(answer(9, 0x101)));
    assert_eq!((inbox.waiting(), inbox.queued()), (4, 2));
    assert_eq!(inbox.take(), Some(answer(8, 0x100)));
    assert_eq!(inbox.take(), Some(answer(9, 0x101)));
    assert_eq!(inbox.take(), Some(request(0x40, 3)));
    assert_eq!(inbox.take(), Some(request(0x41, 4)));
    assert_eq!((inbox.waiting(), inbox.take()), (0, None));
}

#[test]
fn a_message_queue_listen_leaves_answers_where_they_are() {
    let inbox = boxed();
    assert!(inbox.answer(answer(8, 0x100)));
    assert!(inbox.post(request(0x40, 3), 3, || true));
    assert_eq!(inbox.take_message(), Some(request(0x40, 3)));
    assert_eq!(inbox.take_message(), None);
    assert_eq!(inbox.take(), Some(answer(8, 0x100)));
}

#[test]
fn a_full_answer_queue_refuses_without_overwriting_and_a_full_request_queue_does_not_keep_answers_out() {
    let inbox = boxed();
    for i in 0..MESSAGES { assert!(inbox.post(request(0x100 + i as u64, 3), 3, || true)); }
    for i in 0..REPLIES { assert!(inbox.answer(answer(8, i as u64))); }
    for _ in 0..5 { assert!(!inbox.answer(answer(9, 0x999))); }
    assert_eq!(inbox.take(), Some(answer(8, 0)));
    assert!(inbox.answer(answer(9, 0x999)), "room again after one was taken");
    for i in 1..REPLIES { assert_eq!(inbox.take(), Some(answer(8, i as u64))); }
    assert_eq!(inbox.take(), Some(answer(9, 0x999)));
}

#[test]
fn a_taken_event_leaves_no_copy_in_its_slot() {
    let inbox = boxed();
    assert!(inbox.post([u64::MAX; 6], 3, || true));
    assert!(inbox.answer([u64::MAX; 6]));
    assert_eq!(inbox.take(), Some([u64::MAX; 6]));
    assert_eq!(inbox.take(), Some([u64::MAX; 6]));
    // The whole object now holds no all-ones word: both slots were zeroed as they left.
    let words = unsafe { core::slice::from_raw_parts(&*inbox as *const Inbox as *const u64, core::mem::size_of::<Inbox>() / 8) };
    assert!(words.iter().all(|w| *w != u64::MAX));
}

#[test]
fn a_retired_owner_owes_nothing_and_holds_nothing() {
    let inbox = boxed();
    for caller in [3, 9, 15] { assert!(inbox.post(request(0x40, caller), caller, || true)); }
    assert!(inbox.answer(answer(8, 1)));
    assert_eq!(inbox.clear(), (3, 1));
    for caller in [3, 9, 15] { assert!(!inbox.settle(caller)); }
    assert_eq!((inbox.waiting(), inbox.take()), (0, None));
    assert_eq!(inbox.clear(), (0, 0));
}

#[test]
fn a_restart_tells_each_owed_caller_once_even_when_it_must_ask_again() {
    let inbox = boxed();
    for caller in [3, 9, 9, 15] { assert!(inbox.post(request(0x40, caller), caller, || true)); }
    assert!(inbox.settle(15), "an answered caller is not waiting");
    let mut told = Vec::new();
    // Caller 9 has no room yet: the pass stops, and whoever accepted is not asked again.
    assert_eq!(inbox.try_tell(|caller| { if caller == 9 { return false; } told.push(caller); true }), None);
    assert_eq!(inbox.try_tell(|caller| { told.push(caller); true }), Some(()));
    told.sort();
    assert_eq!(told, [3, 9]);
    assert_eq!(inbox.try_tell(|_| panic!("nobody is owed now")), Some(()));
    assert!(!inbox.settle(3) && !inbox.settle(9));
}

#[test]
fn a_timer_path_never_waits_for_a_held_lock() {
    let inbox = boxed();
    assert!(inbox.post(request(0x40, 3), 3, || true));
    let guard = inbox.try_lock().expect("free");
    assert!(inbox.try_lock().is_none());
    assert_eq!(inbox.try_tell(|_| true), None);
    assert_eq!(inbox.try_answer(answer(8, 1)), None);
    drop(guard);
    assert_eq!(inbox.try_answer(answer(8, 1)), Some(true));
    assert_eq!(inbox.try_tell(|_| true), Some(()));
}

#[test]
fn concurrent_callers_and_one_receiver_lose_nothing_and_owe_exactly_what_was_accepted() {
    use std::sync::{atomic::{AtomicU64, Ordering}, Arc};
    let inbox: Arc<Inbox> = Arc::from(boxed());
    let accepted = Arc::new(AtomicU64::new(0));
    const PER: u64 = 5000;
    let callers: Vec<_> = (1..=4u32).map(|caller| {
        let (inbox, accepted) = (inbox.clone(), accepted.clone());
        std::thread::spawn(move || {
            let mut sent = 0;
            while sent < PER {
                if inbox.post([0x40, caller as u64, sent, 0, 0, 0], caller, || true) { sent += 1; accepted.fetch_add(1, Ordering::Relaxed); }
                else { std::thread::yield_now(); }
            }
        })
    }).collect();
    let mut next = [0u64; 5];
    let mut taken = 0;
    while taken < 4 * PER {
        match inbox.take() {
            // Each caller's requests arrive in the order it sent them.
            Some(e) => { assert_eq!(e[2], next[e[1] as usize]); next[e[1] as usize] += 1; taken += 1; assert!(answered(&inbox, e[1] as u32)); }
            None => std::thread::yield_now(),
        }
    }
    for c in callers { c.join().unwrap(); }
    assert_eq!(accepted.load(Ordering::Relaxed), 4 * PER);
    for caller in 1..=4 { assert!(!inbox.settle(caller)); }
    assert_eq!(inbox.waiting(), 0);
}
