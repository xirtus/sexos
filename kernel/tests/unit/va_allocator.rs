// SPDX-License-Identifier: GPL-3.0-only
//! Unit tests of `kernel/src/memory/va_allocator.rs`, included there under `cfg(test)`.
use super::*;
fn unchanged(initial:u64,size:usize){
    let cursor=AtomicU64::new(initial);
    assert_eq!(allocate_from(&cursor,size),None);
    assert_eq!(cursor.load(Ordering::SeqCst),initial);
}
#[test]
fn page_rounding_preserves_exact_start_and_nonoverlap(){
    let cursor=AtomicU64::new(SHARED_VA_START);
    let mut expected=SHARED_VA_START;
    for(size,pages)in[(1usize,1u64),(4095,1),(4096,1),(4097,2),(8192,2)]{
        assert_eq!(allocate_from(&cursor,size),Some(expected));
        expected+=pages*PAGE_SIZE;assert_eq!(cursor.load(Ordering::SeqCst),expected);
    }
}
#[test]
fn zero_and_rounding_overflow_leave_cursor_unchanged(){
    unchanged(SHARED_VA_START,0);
    #[cfg(target_pointer_width="64")]
    for size in[usize::MAX,usize::MAX-4094,usize::MAX-4095]{unchanged(SHARED_VA_START,size);}
}
#[test]
fn final_page_can_be_reserved_once_then_arena_is_exhausted(){
    let cursor=AtomicU64::new(USER_VA_END-PAGE_SIZE);
    assert_eq!(allocate_from(&cursor,4096),Some(USER_VA_END-PAGE_SIZE));
    assert_eq!(cursor.load(Ordering::SeqCst),USER_VA_END);
    assert_eq!(allocate_from(&cursor,1),None);assert_eq!(cursor.load(Ordering::SeqCst),USER_VA_END);
    unchanged(USER_VA_END-PAGE_SIZE,4097);
}
#[test]
fn invalid_or_noncanonical_cursor_cannot_wrap_or_escape_arena(){
    for initial in[0,SHARED_VA_START-PAGE_SIZE,SHARED_VA_START-1,SHARED_VA_START+1,USER_VA_END,USER_VA_END+PAGE_SIZE,u64::MAX,u64::MAX-4095]{
        unchanged(initial,4096);
    }
}
#[test]
fn exact_remaining_arena_succeeds_but_oversized_reservation_does_not(){
    let cursor=AtomicU64::new(USER_VA_END-2*PAGE_SIZE);
    assert_eq!(allocate_from(&cursor,8192),Some(USER_VA_END-2*PAGE_SIZE));
    assert_eq!(cursor.load(Ordering::SeqCst),USER_VA_END);
    unchanged(USER_VA_END-2*PAGE_SIZE,8193);
    #[cfg(target_pointer_width="64")]
    unchanged(SHARED_VA_START,(USER_VA_END-SHARED_VA_START+PAGE_SIZE)as usize);
}
#[test]
fn contended_successes_are_distinct_page_reservations(){
    let cursor=std::sync::Arc::new(AtomicU64::new(SHARED_VA_START));
    let mut workers=Vec::new();
    for _ in 0..8{
        let cursor=std::sync::Arc::clone(&cursor);
        workers.push(std::thread::spawn(move||{
            (0..128).map(|_|allocate_from(&cursor,1).unwrap()).collect::<Vec<_>>()
        }));
    }
    let mut starts=Vec::new();for worker in workers{starts.extend(worker.join().unwrap());}starts.sort_unstable();
    assert_eq!(starts.len(),1024);
    for(index,start)in starts.into_iter().enumerate(){assert_eq!(start,SHARED_VA_START+index as u64*PAGE_SIZE);}
    assert_eq!(cursor.load(Ordering::SeqCst),SHARED_VA_START+1024*PAGE_SIZE);
}
