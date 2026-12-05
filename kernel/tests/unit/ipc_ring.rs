// SPDX-License-Identifier: GPL-3.0-only
//! Unit tests of `kernel/src/ipc_ring.rs`, included there under `cfg(test)`.
use super::*;
#[test]fn consumed_payload_bytes_are_zero_before_wrap_reuse(){
    let ring=RingBuffer::<u64,2>::new();ring.enqueue(u64::MAX).unwrap();ring.enqueue(19).unwrap();
    assert_eq!(ring.dequeue(),Some(u64::MAX));
    unsafe{let slot=(*ring.buffer[0].get()).as_ptr().cast::<u8>();for at in 0..8{assert_eq!(core::ptr::read_volatile(slot.add(at)),0);}}
    ring.enqueue(23).unwrap();assert_eq!(ring.dequeue(),Some(19));assert_eq!(ring.dequeue(),Some(23));assert_eq!(ring.dequeue(),None);
    for slot in &ring.buffer{unsafe{assert_eq!((*slot.get()).assume_init_read(),0);}}
}
#[test]fn busy_consumer_turn_cannot_claim_or_erase_a_slot(){
    let ring=RingBuffer::<u64,1>::new();ring.enqueue(7).unwrap();ring.reader.store(true,Ordering::Release);
    assert_eq!(ring.dequeue(),None);assert_eq!(ring.len(),1);ring.reader.store(false,Ordering::Release);assert_eq!(ring.dequeue(),Some(7));
}
#[test]fn concurrent_consumers_move_each_owned_value_once(){
    use std::sync::{Arc,atomic::{AtomicUsize,Ordering as O}};
    let ring=Arc::new(RingBuffer::<usize,64>::new());let next=Arc::new(AtomicUsize::new(0));let sum=Arc::new(AtomicUsize::new(0));
    let producer={let ring=ring.clone();std::thread::spawn(move||for value in 1..=2000{while ring.enqueue(value).is_err(){std::thread::yield_now();}})};
    let readers:std::vec::Vec<_>=(0..4).map(|_|{let ring=ring.clone();let next=next.clone();let sum=sum.clone();std::thread::spawn(move||while next.load(O::Acquire)<2000{if let Some(value)=ring.dequeue(){sum.fetch_add(value,O::Relaxed);next.fetch_add(1,O::Release);}else{std::thread::yield_now();}})}).collect();
    producer.join().unwrap();for reader in readers{reader.join().unwrap();}assert_eq!(next.load(O::Relaxed),2000);assert_eq!(sum.load(O::Relaxed),2000*2001/2);
}
