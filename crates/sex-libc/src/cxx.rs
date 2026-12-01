// SPDX-License-Identifier: GPL-3.0-only
//! What C++ code needs from the C library beyond C: running static constructors and
//! recording destructors for program exit or explicit DSO finalization.
use alloc::vec::Vec;
use spin::Mutex;
use crate::{c_int, c_void};

#[cfg(any(target_os = "none", target_os = "hermit"))]
unsafe extern "C" {
    static __init_array_start: [unsafe extern "C" fn(); 0];
    static __init_array_end: [unsafe extern "C" fn(); 0];
}

/// Runs the program's static constructors (`.init_array`) once, in order. A program
/// with C++ calls this at start, before any C++ code.
#[cfg(any(target_os = "none", target_os = "hermit"))]
pub unsafe fn run_constructors() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, core::sync::atomic::Ordering::AcqRel) { return; }
    let mut at = core::ptr::addr_of!(__init_array_start) as *const unsafe extern "C" fn();
    let end = core::ptr::addr_of!(__init_array_end) as *const unsafe extern "C" fn();
    while at < end {
        unsafe { (*at)() };
        at = unsafe { at.add(1) };
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub static mut __dso_handle: *mut c_void = core::ptr::null_mut();

struct Destructor {
    call: unsafe extern "C" fn(*mut c_void),
    arg: usize,
    dso: usize,
}

static AT_EXIT: Mutex<Vec<Destructor>> = Mutex::new(Vec::new());

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn __cxa_atexit(
    call: unsafe extern "C" fn(*mut c_void),
    arg: *mut c_void,
    dso: *mut c_void,
) -> c_int {
    let mut entries = AT_EXIT.lock();
    if entries.try_reserve(1).is_err() {
        return -1;
    }
    entries.push(Destructor { call, arg: arg as usize, dso: dso as usize });
    0
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn atexit(f: unsafe extern "C" fn()) -> c_int {
    unsafe extern "C" fn call(f: *mut c_void) { let f: unsafe extern "C" fn() = unsafe { core::mem::transmute(f) }; unsafe { f() } }
    unsafe { __cxa_atexit(call, f as *mut c_void, core::ptr::null_mut()) }
}

/// Claim each entry before releasing the lock. A callback may register another
/// destructor or call back into finalization before it returns.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn __cxa_finalize(dso: *mut c_void) {
    loop {
        let entry = {
            let mut entries = AT_EXIT.lock();
            if dso.is_null() {
                entries.pop()
            } else {
                entries.iter().rposition(|entry| entry.dso == dso as usize)
                    .map(|i| entries.remove(i))
            }
        };
        let Some(entry) = entry else { return };
        unsafe { (entry.call)(entry.arg as *mut c_void) };
    }
}

pub(crate) fn run_at_exit() {
    unsafe { __cxa_finalize(core::ptr::null_mut()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finalizes_by_dso_in_reverse_order_including_new_registrations() {
        static LOG: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        static FIRST: u8 = 1;
        static SECOND: u8 = 2;
        let first = core::ptr::addr_of!(FIRST) as *mut c_void;
        let second = core::ptr::addr_of!(SECOND) as *mut c_void;

        unsafe extern "C" fn record(arg: *mut c_void) {
            LOG.lock().push(arg as usize);
        }
        unsafe extern "C" fn add(arg: *mut c_void) {
            unsafe { __cxa_atexit(record, 101 as *mut c_void, arg) };
        }
        unsafe {
            for i in 1..=100 {
                assert_eq!(__cxa_atexit(record, i as *mut c_void, first), 0);
            }
            assert_eq!(__cxa_atexit(record, 102 as *mut c_void, second), 0);
            assert_eq!(__cxa_atexit(add, first, first), 0);
            __cxa_finalize(first);
            __cxa_finalize(first);
            assert_eq!(*LOG.lock(), (1..=101).rev().collect::<Vec<_>>());
            __cxa_finalize(second);
            assert_eq!(LOG.lock().last(), Some(&102));
        }
    }

    #[test]
    fn concurrent_finalizers_claim_each_entry_once() {
        use core::sync::atomic::{AtomicUsize, Ordering};
        static CALLS: [AtomicUsize; 128] = [const { AtomicUsize::new(0) }; 128];
        static DSO: u8 = 3;

        unsafe extern "C" fn count(arg: *mut c_void) {
            CALLS[arg as usize].fetch_add(1, Ordering::Relaxed);
        }
        let dso = || core::ptr::addr_of!(DSO) as *mut c_void;
        std::thread::scope(|scope| {
            for start in (0..CALLS.len()).step_by(16) {
                scope.spawn(move || {
                    for i in start..start + 16 {
                        unsafe { assert_eq!(__cxa_atexit(count, i as *mut c_void, dso()), 0) };
                    }
                    unsafe { __cxa_finalize(dso()) };
                });
            }
        });
        assert!(CALLS.iter().all(|calls| calls.load(Ordering::Relaxed) == 1));
    }

}
