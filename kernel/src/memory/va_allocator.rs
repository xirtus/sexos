// kernel/src/memory/va_allocator.rs
//! Monotonic GLOBAL_VAS address reservation only. This neither maps memory nor
//! grants access, allocates physical frames, or creates a capability.
use core::sync::atomic::{AtomicU64, Ordering};

const SHARED_VA_START:u64=0x_4000_0000_0000;
/// Reservations end where the kernel heap's fixed range begins (`HEAP_START`), so a
/// large reservation can never run into it or the program records above it.
pub const SHARED_VA_END:u64=0x_4444_4444_0000;
const USER_VA_END:u64=SHARED_VA_END;
const PAGE_SIZE:u64=4096;
static NEXT_VA:AtomicU64=AtomicU64::new(SHARED_VA_START);

fn allocate_from(cursor:&AtomicU64,size:usize)->Option<u64>{
    let bytes=u64::try_from(size).ok()?;
    if bytes==0{return None;}
    let rounded=bytes.checked_add(PAGE_SIZE-1)? & !(PAGE_SIZE-1);
    let mut current=cursor.load(Ordering::Relaxed);
    loop {
        if current<SHARED_VA_START || current>=USER_VA_END || current%PAGE_SIZE!=0{return None;}
        let next=current.checked_add(rounded)?;
        if next>USER_VA_END{return None;}
        match cursor.compare_exchange_weak(current,next,Ordering::SeqCst,Ordering::Relaxed){
            Ok(_)=>return Some(current),
            Err(observed)=>current=observed,
        }
    }
}

pub fn allocate_va(size:usize)->Option<u64>{allocate_from(&NEXT_VA,size)}


#[cfg(test)]
#[path = "../../tests/unit/va_allocator.rs"]
mod tests;
