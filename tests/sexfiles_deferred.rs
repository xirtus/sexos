#![allow(dead_code)]
extern crate self as sex_pdx;
#[path="../crates/sex-pdx/src/app_catalog.rs"]pub mod app_catalog;
#[path = "../crates/sex-pdx/src/document.rs"] pub mod document;
#[path = "../crates/sex-pdx/src/app_lifecycle.rs"]
pub mod app_lifecycle;
#[path = "../servers/sexfiles/src/defer_queue.rs"]
mod queue;
use app_lifecycle::OP_APP_EXIT;
// Independent actual-BOOT goldens: 61 terminal lanes, 19 document clients.
const APP_TARGETS:[u64;61]=[9,12,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79];
const DOCUMENT_TARGETS:[u32;19]=[9,16,18,19,20,21,22,23,32,33,34,35,36,37,38,39,15,30,31];
#[test]
fn full_ordinary_backlog_cannot_consume_kernel_terminal_capacity() {
    assert_eq!(APP_TARGETS,app_catalog::TARGETS.map(u64::from));
    assert_eq!(DOCUMENT_TARGETS,app_catalog::DOCUMENT_TARGETS);
    let mut q = queue::Deferred::new();
    let requests: Vec<_> = (0..8).map(|i| (0x4D, 9, i, 0, 0)).collect();
    for &m in &requests {
        assert!(q.push(m));
    }
    assert!(!q.push((0x4D, 16, 99, 0, 0)));
    for pd in APP_TARGETS {
        assert!(q.push((OP_APP_EXIT, 0, pd, pd, 0)));
    }
    assert_eq!(q.len(), 69);
    // Replayed hints coalesce and cannot crowd out another terminal subject.
    for _ in 0..100 {
        assert!(q.push((OP_APP_EXIT, 0, 9, 9, 0)));
    }
    for pd in APP_TARGETS {
        assert_eq!(q.pop(), Some((OP_APP_EXIT, 0, pd, pd, 0)));
    }
    for m in requests {
        assert_eq!(q.pop(), Some(m));
    }
    assert_eq!(q.pop(), None);
}
#[test]
fn forged_or_wide_exit_payloads_have_no_priority_and_queue_is_reusable() {
    let mut q = queue::Deferred::new();
    let fake = (OP_APP_EXIT, 3, 9, 9, 0);
    assert!(q.push(fake));
    assert!(q.push((OP_APP_EXIT, 0, 16, 16, 0)));
    assert_eq!(q.pop(), Some((OP_APP_EXIT, 0, 16, 16, 0)));
    assert_eq!(q.pop(), Some(fake));
    for m in [
        (OP_APP_EXIT, 0, 0, 9, 0),
        (OP_APP_EXIT, 0, 9, 0, 0),
        (OP_APP_EXIT, 0, 1u64 << 32, 9, 0),
        (OP_APP_EXIT, 0, 9, 9, 1),
    ] {
        assert!(q.push(m));
        assert!(q.push((OP_APP_EXIT, 0, 9, 9, 0)));
        assert_eq!(q.pop(), Some((OP_APP_EXIT, 0, 9, 9, 0)));
        assert_eq!(q.pop(), Some(m));
    }
    assert_eq!(q.len(), 0);
}

#[test]
fn ordinary_pressure_cannot_steal_any_incarnation_document_window(){
 let mut q=queue::Deferred::new();let mut expected=vec![];
 for i in 0..8{let m=(0x99,12,i,0,0);assert!(q.push(m));expected.push(m);}
 for seq in 1..=4{for pd in DOCUMENT_TARGETS{let r=document::Request{seq,kind:document::READ,object:3,offset:(seq-1)*4,a:4,b:0};let m=(document::OP,pd,r.header(),r.a,r.b);assert!(q.push(m));expected.push(m);}}
 assert_eq!(q.len(),84);
 for pd in DOCUMENT_TARGETS{let r=document::Request{seq:5,kind:document::READ,object:3,offset:16,a:4,b:0};assert!(!q.push((document::OP,pd,r.header(),r.a,r.b)));}
 assert!(!q.push((0x99,12,8,0,0)));
 for pd in APP_TARGETS{assert!(q.push((OP_APP_EXIT,0,pd,pd,0)));}
 assert_eq!(q.len(),145);
 for pd in APP_TARGETS{assert_eq!(q.pop(),Some((OP_APP_EXIT,0,pd,pd,0)));}
 for m in expected{assert_eq!(q.pop(),Some(m));assert!(q.push(m));assert_eq!(q.len(),84);}
 // The second pass preserves the same FIFO and restores all capacity.
 for _ in 0..84{assert!(q.pop().is_some());}assert_eq!(q.pop(),None);
}
#[test]
fn foreign_and_malformed_document_messages_cannot_take_reserved_capacity(){
 let mut q=queue::Deferred::new();let r=document::Request{seq:1,kind:document::INFO,object:3,offset:0,a:0,b:0};
 for pd in [0,1,3,12,17,24,25,u32::MAX]{assert!(q.push((document::OP,pd,r.header(),0,0)));}
 assert!(!q.push((document::OP,9,0,0,0)));
 for pd in DOCUMENT_TARGETS{assert!(q.push((document::OP,pd,r.header(),0,0)));}
}
#[test]
fn exact_abort_has_independent_capacity_after_all_data_and_ordinary_slots(){
 let mut q=queue::Deferred::new();let mut expected=vec![];
 for i in 0..8{let m=(0x99,12,i,0,0);assert!(q.push(m));expected.push(m);}
 for pd in DOCUMENT_TARGETS{for seq in 1..=4{let r=document::Request{seq,kind:document::WRITE,object:3,offset:(seq-1)*16,a:0,b:0};let m=(document::OP,pd,r.header(),0,0);assert!(q.push(m));expected.push(m);}}
 for pd in DOCUMENT_TARGETS{let r=document::Request{seq:5,kind:document::ABORT,object:0,offset:0,a:0,b:0};let m=(document::OP,pd,r.header(),0,0);assert!(q.push(m));assert!(q.push(m));expected.push(m);}
 assert_eq!(q.len(),103);
 for pd in APP_TARGETS{assert!(q.push((OP_APP_EXIT,0,pd,pd,0)));}assert_eq!(q.len(),164);
 for pd in APP_TARGETS{assert_eq!(q.pop(),Some((OP_APP_EXIT,0,pd,pd,0)));}
 for m in expected{assert_eq!(q.pop(),Some(m));}assert_eq!(q.pop(),None);
}
#[test]
fn newer_abort_replaces_only_its_own_cancel_slot_at_latest_fifo_position(){
 let mut q=queue::Deferred::new();let abort=|pd,seq|(document::OP,pd,document::Request{seq,kind:document::ABORT,object:0,offset:0,a:0,b:0}.header(),0,0);
 assert!(q.push(abort(9,5)));let ordinary=(0x99,12,0,0,0);assert!(q.push(ordinary));assert!(q.push(abort(16,5)));
 assert!(q.push(abort(9,6)));assert_eq!(q.len(),3);assert!(!q.push(abort(9,4)));
 assert_eq!(q.pop(),Some(ordinary));assert_eq!(q.pop(),Some(abort(16,5)));assert_eq!(q.pop(),Some(abort(9,6)));assert_eq!(q.pop(),None);
 assert!(q.push(abort(9,7)));assert_eq!(q.pop(),Some(abort(9,7)));
}

#[test]
fn last_quil_and_browser_keep_independent_abort_slots_at_absolute_capacity(){
 let mut q=queue::Deferred::new();let mut expected=vec![];
 // Independent current-BOOT golden: 16 Quil and all three Browser incarnations.
 let owners=DOCUMENT_TARGETS;
 assert_eq!(document::WINDOW,4,"fixture pins the admitted wire window");
 for n in 0..8{let m=(0x99,12,n,0,0);assert!(q.push(m));expected.push(m);}
 for pd in owners{for seq in 1..=4{
  let r=document::Request{seq,kind:document::WRITE,object:3,offset:(seq-1)*16,a:seq as u64,b:0};
  let m=(document::OP,pd,r.header(),r.a,r.b);assert!(q.push(m));expected.push(m);
 }}
 let abort=|pd,seq|(document::OP,pd,document::Request{seq,kind:document::ABORT,object:0,offset:0,a:0,b:0}.header(),0,0);
 for pd in owners{let m=abort(pd,5);assert!(q.push(m));expected.push(m);}
 assert_eq!(q.len(),103);
 for (pd,seq) in [(39,6),(31,7)]{
  let old=abort(pd,5);let new=abort(pd,seq);
  assert!(q.push(new));assert_eq!(q.len(),103);
  expected.remove(expected.iter().position(|m|*m==old).unwrap());expected.push(new);
  assert!(q.push(new),"exact repeated abort coalesces");
  assert!(!q.push(old),"stale abort cannot displace the retained request");
  let malformed=document::Request{seq:8,kind:document::ABORT,object:3,offset:0,a:0,b:0};
  assert!(!q.push((document::OP,pd,malformed.header(),0,0)),"noncanonical abort cannot bypass full data window");
 }
 assert!(!q.push(abort(24,9)),"untracked subject has no reserved abort slot");
 for m in expected{assert_eq!(q.pop(),Some(m));}
 assert_eq!(q.pop(),None);
 for pd in owners{let m=abort(pd,9);assert!(q.push(m));assert_eq!(q.pop(),Some(m));}
}

#[test]
fn deferred_stamps_survive_priority_and_cannot_be_relabelled_as_a_new_run() {
    let mut q = queue::Deferred::new();
    let request = (0x2c0, 42, 17, 0, 32);
    let old = queue::Stamped { message: request, caller_task: 0x4000_0001 };
    let next = queue::Stamped { message: request, caller_task: 0x4000_0002 };
    assert!(q.push_stamped(old));
    let exit = queue::Stamped { message: (OP_APP_EXIT, 0, 42, old.caller_task as u64, 0), caller_task: 0 };
    assert!(q.push_stamped(exit));
    assert!(q.push_stamped(next));
    assert_eq!(q.pop_stamped(), Some(exit));
    let replay = q.pop_stamped().unwrap();
    assert_eq!(replay, old);
    assert_ne!(replay.caller_task, next.caller_task, "current task cannot replace an old request's stamped owner");
    assert_eq!(q.pop_stamped(), Some(next));
    assert_eq!(q.pop_stamped(), None);
}
#[test]
fn cancellation_replacement_moves_its_own_stamped_envelope_with_the_payload() {
    let mut q = queue::Deferred::new();
    let abort = |seq, task| queue::Stamped {
        message: (document::OP, 9, document::Request { seq, kind: document::ABORT, object: 0, offset: 0, a: 0, b: 0 }.header(), 0, 0),
        caller_task: task,
    };
    assert!(q.push_stamped(abort(5, 91)));
    let other = queue::Stamped { message: (0x99, 12, 0, 0, 0), caller_task: 109 };
    assert!(q.push_stamped(other));
    assert!(q.push_stamped(abort(6, 92)));
    assert_eq!(q.pop_stamped(), Some(other));
    assert_eq!(q.pop_stamped(), Some(abort(6, 92)));
    assert_eq!(q.pop_stamped(), None);
}
#[test]
fn stamped_queue_memory_is_bounded_without_changing_wire_payload() {
    assert_eq!(core::mem::size_of::<queue::Message>(), 40);
    assert_eq!(core::mem::size_of::<queue::Stamped>(), 48);
}

#[test]
fn exact_task_retirement_frees_only_its_requests_before_rebind() {
    let mut q = queue::Deferred::new();
    let old = queue::Stamped {
        message: (0x99, 42, 1, 0, 0),
        caller_task: 107,
    };
    let next = queue::Stamped {
        message: (0x99, 42, 2, 0, 0),
        caller_task: 108,
    };
    let peer = queue::Stamped {
        message: (0x99, 43, 3, 0, 0),
        caller_task: 107,
    };
    for item in [old, next, peer, old] {
        assert!(q.push_stamped(item));
    }
    let exit = queue::Stamped {
        message: (OP_APP_EXIT, 0, 42, 107, 0),
        caller_task: 0,
    };
    assert!(q.push_stamped(exit));
    assert_eq!(q.retire_task(0, 107), 0);
    assert_eq!(q.retire_task(42, 0), 0);
    assert_eq!(q.retire_task(42, 107), 2);
    assert_eq!(q.len(), 3);
    assert_eq!(q.pop_stamped(), Some(exit));
    assert_eq!(q.pop_stamped(), Some(next));
    assert_eq!(q.pop_stamped(), Some(peer));
    assert_eq!(q.pop_stamped(), None);
    for _ in 0..8 {
        assert!(q.push_stamped(next));
    }
    assert!(!q.push_stamped(old));
}
#[test]
fn retiring_document_data_and_cancel_restores_the_correct_reserved_counters() {
    let mut q = queue::Deferred::new();
    let request = |kind, seq, task| queue::Stamped {
        message: (
            document::OP,
            9,
            document::Request {
                seq,
                kind,
                object: if kind == document::ABORT { 0 } else { 3 },
                offset: 0,
                a: 0,
                b: 0,
            }
            .header(),
            0,
            0,
        ),
        caller_task: task,
    };
    for seq in 1..=4 {
        assert!(q.push_stamped(request(document::READ, seq, 91)));
    }
    assert!(q.push_stamped(request(document::ABORT, 5, 91)));
    assert_eq!(q.retire_task(9, 91), 5);
    assert_eq!(q.len(), 0);
    for seq in 1..=4 {
        assert!(q.push_stamped(request(document::READ, seq, 92)));
    }
    assert!(q.push_stamped(request(document::ABORT, 5, 92)));
    assert!(!q.push_stamped(request(document::READ, 6, 92)));
}
