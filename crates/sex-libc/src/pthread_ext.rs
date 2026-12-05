// SPDX-License-Identifier: GPL-3.0-only
//! The rest of `<pthread.h>`, `<semaphore.h>`, `<sched.h>` and `<signal.h>` that
//! ported engines call (WebKit's WTF and libpas, Mesa's util, ICU, CPython):
//! barriers, spinlocks, semaphores, timed locks, the attribute getters, CPU sets.
//!
//! All of it runs on the program's own workers and sleeps in the kernel on an address
//! (`program_threads` WAIT/WAKE), as `pthread.rs` does. Scheduling policy and priority
//! belong to the system, not the program: they are accepted and reported as the
//! defaults. Process-shared objects are the same as private ones (a SexOS program is
//! one address space). Signals are never delivered on SexOS: handlers and masks are
//! recorded so programs that install them start normally, as on WASI.
use crate::pthread::{atom, me, pthread_attr_t, pthread_condattr_t, pthread_mutex_t, pthread_mutexattr_t, pthread_rwlock_t, pthread_t, wait, wake, EBUSY, ETIMEDOUT};
use crate::time::timespec;
use crate::{c_char, c_int, c_uint, c_void, EINVAL, ENOSYS};
use core::sync::atomic::{AtomicU32, Ordering};
use sex_pdx::program_threads as t;

/// Milliseconds left until `at` on `clock` (rounded up), or `None` once it has passed.
pub(crate) fn left_ms(clock: c_int, at: *const timespec) -> Option<u64> {
    let deadline = unsafe { (*at).tv_sec as i128 * 1_000_000_000 + (*at).tv_nsec as i128 };
    let mut now = timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { crate::time::clock_gettime(clock, &mut now) };
    let left = deadline - (now.tv_sec as i128 * 1_000_000_000 + now.tv_nsec as i128);
    if left <= 0 { None } else { Some((left as u128).div_ceil(1_000_000).clamp(1, u32::MAX as u128) as u64) }
}

const PRIVATE: c_int = 0;
const SHARED: c_int = 1;
fn pshared_ok(v: c_int) -> bool { v == PRIVATE || v == SHARED }

// ── mutex attributes and timed locks ─────────────────────────────────────────
// pthread_mutexattr_t: type in bits 0-7, pshared bit 8, robust bit 9, protocol 10-11.

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_gettype(a: *const pthread_mutexattr_t, out: *mut c_int) -> c_int {
    unsafe { *out = ((*a).kind & 0xff) as c_int }; 0
}
macro_rules! attr_bits {
    ($set:ident, $get:ident, $ty:ty, $field:ident, $shift:expr, $mask:expr, $ok:expr) => {
        #[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
        pub unsafe extern "C" fn $set(a: *mut $ty, v: c_int) -> c_int {
            if !$ok(v) { return EINVAL; }
            unsafe { (*a).$field = ((*a).$field & !($mask << $shift)) | ((v as c_uint & $mask) << $shift) }; 0
        }
        #[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
        pub unsafe extern "C" fn $get(a: *const $ty, out: *mut c_int) -> c_int {
            unsafe { *out = (((*a).$field >> $shift) & $mask) as c_int }; 0
        }
    };
}
attr_bits!(pthread_mutexattr_setpshared, pthread_mutexattr_getpshared, pthread_mutexattr_t, kind, 8, 1, pshared_ok);
attr_bits!(pthread_mutexattr_setrobust, pthread_mutexattr_getrobust, pthread_mutexattr_t, kind, 9, 1, |v| v == 0 || v == 1);
attr_bits!(pthread_mutexattr_setprotocol, pthread_mutexattr_getprotocol, pthread_mutexattr_t, kind, 10, 3, |v| (0..=2).contains(&v));
attr_bits!(pthread_condattr_setpshared, pthread_condattr_getpshared, pthread_condattr_t, value, 31, 1, pshared_ok);

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_condattr_getclock(a: *const pthread_condattr_t, out: *mut c_int) -> c_int {
    unsafe { *out = ((*a).value & 0x7fff_ffff) as c_int }; 0
}

/// A robust mutex's owner never dies without the program ending, so it is always consistent.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_mutex_consistent(_m: *mut pthread_mutex_t) -> c_int { 0 }

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_mutex_timedlock(m: *mut pthread_mutex_t, at: *const timespec) -> c_int {
    loop {
        match unsafe { crate::pthread::pthread_mutex_trylock(m) } {
            EBUSY => {}
            r => return r,
        }
        let w = unsafe { &(*m).words };
        if w[0] as c_int == crate::pthread::PTHREAD_MUTEX_ERRORCHECK && atom(&w[2]).load(Ordering::Relaxed) == me() {
            return crate::pthread::EDEADLK;
        }
        let lock = atom(&w[1]);
        // Mark sleepers (2) so the holder's unlock wakes us, then sleep with a limit.
        let Some(ms) = left_ms(0, at) else { return ETIMEDOUT };
        if lock.swap(2, Ordering::Acquire) == 0 {
            // Took it while marking.
            atom(&w[2]).store(me(), Ordering::Relaxed);
            atom(&w[3]).store(1, Ordering::Relaxed);
            return 0;
        }
        t::wait_for(lock.as_ptr(), 2, ms);
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_mutex_getprioceiling(_m: *const pthread_mutex_t, out: *mut c_int) -> c_int { unsafe { *out = 0 }; 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_mutex_setprioceiling(_m: *mut pthread_mutex_t, _p: c_int, old: *mut c_int) -> c_int {
    if !old.is_null() { unsafe { *old = 0 } } 0
}

// ── read-write lock extras ───────────────────────────────────────────────────

#[repr(C)] pub struct pthread_rwlockattr_t { value: [c_uint; 2] }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_rwlockattr_init(a: *mut pthread_rwlockattr_t) -> c_int { unsafe { (*a).value = [0; 2] }; 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_rwlockattr_destroy(_a: *mut pthread_rwlockattr_t) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_rwlockattr_setpshared(a: *mut pthread_rwlockattr_t, v: c_int) -> c_int {
    if !pshared_ok(v) { return EINVAL; }
    unsafe { (*a).value[0] = v as c_uint }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_rwlockattr_getpshared(a: *const pthread_rwlockattr_t, out: *mut c_int) -> c_int {
    unsafe { *out = (*a).value[0] as c_int }; 0
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_timedrdlock(l: *mut pthread_rwlock_t, at: *const timespec) -> c_int {
    let s = atom(unsafe { &(*l).words[0] });
    loop {
        if unsafe { crate::pthread::pthread_rwlock_tryrdlock(l) } == 0 { return 0; }
        let Some(ms) = left_ms(0, at) else { return ETIMEDOUT };
        let v = s.load(Ordering::Relaxed);
        if v & (1 << 31) != 0 { t::wait_for(s.as_ptr(), v, ms); }
    }
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_timedwrlock(l: *mut pthread_rwlock_t, at: *const timespec) -> c_int {
    let s = atom(unsafe { &(*l).words[0] });
    loop {
        if unsafe { crate::pthread::pthread_rwlock_trywrlock(l) } == 0 { return 0; }
        let Some(ms) = left_ms(0, at) else { return ETIMEDOUT };
        let v = s.load(Ordering::Relaxed);
        if v != 0 { t::wait_for(s.as_ptr(), v, ms); }
    }
}

// ── thread attributes ────────────────────────────────────────────────────────
// pthread_attr_t words: [0] stack bytes, [1] detached, [2] stack address (getattr_np),
// [3] guard bytes, [4] inherit, [5] policy, [6] priority.

macro_rules! attr_word {
    ($set:ident, $get:ident, $i:expr, $t:ty) => {
        #[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
        pub unsafe extern "C" fn $set(a: *mut pthread_attr_t, v: $t) -> c_int { unsafe { (*a).words[$i] = v as u64 }; 0 }
        #[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
        pub unsafe extern "C" fn $get(a: *const pthread_attr_t, out: *mut $t) -> c_int { unsafe { *out = (*a).words[$i] as $t }; 0 }
    };
}
attr_word!(pthread_attr_setguardsize, pthread_attr_getguardsize, 3, usize);
attr_word!(pthread_attr_setinheritsched, pthread_attr_getinheritsched, 4, c_int);
attr_word!(pthread_attr_setschedpolicy, pthread_attr_getschedpolicy, 5, c_int);

#[repr(C)] pub struct sched_param { pub sched_priority: c_int, _pad: [c_int; 9] }

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_attr_setschedparam(a: *mut pthread_attr_t, p: *const sched_param) -> c_int {
    unsafe { (*a).words[6] = (*p).sched_priority as u64 }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_attr_getschedparam(a: *const pthread_attr_t, p: *mut sched_param) -> c_int {
    unsafe { (*p).sched_priority = (*a).words[6] as c_int }; 0
}
/// Every thread competes system-wide (PTHREAD_SCOPE_SYSTEM, 0).
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_attr_setscope(_a: *mut pthread_attr_t, scope: c_int) -> c_int { if scope == 0 { 0 } else { ENOSYS } }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_attr_getscope(_a: *const pthread_attr_t, out: *mut c_int) -> c_int { unsafe { *out = 0 }; 0 }

/// The stack a thread runs on comes from the program's heap; a caller's own stack
/// memory is not used, only its size.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_attr_setstack(a: *mut pthread_attr_t, _addr: *mut c_void, bytes: usize) -> c_int {
    unsafe { crate::pthread::pthread_attr_setstacksize(a, bytes) }
}
/// After `pthread_getattr_np`: the thread's stack (lowest address and size).
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_attr_getstack(a: *const pthread_attr_t, addr: *mut *mut c_void, bytes: *mut usize) -> c_int {
    unsafe {
        *addr = (*a).words[2] as *mut c_void;
        crate::pthread::pthread_attr_getstacksize(a, bytes)
    }
}

static DEFAULT_ATTR: AtomicU32 = AtomicU32::new(0);
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_getattr_default_np(a: *mut pthread_attr_t) -> c_int {
    unsafe { crate::pthread::pthread_attr_init(a); (*a).words[0] = DEFAULT_ATTR.load(Ordering::Relaxed) as u64 * 4096 }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_setattr_default_np(a: *const pthread_attr_t) -> c_int {
    DEFAULT_ATTR.store((unsafe { (*a).words[0] } / 4096) as u32, Ordering::Relaxed); 0
}

// ── scheduling: the system's business; accepted, reported as the defaults ──────

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_getschedparam(_th: pthread_t, policy: *mut c_int, p: *mut sched_param) -> c_int {
    unsafe { *policy = 0; (*p).sched_priority = 0 }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_setschedparam(_th: pthread_t, _policy: c_int, _p: *const sched_param) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_setschedprio(_th: pthread_t, _prio: c_int) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn sched_get_priority_max(_policy: c_int) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn sched_get_priority_min(_policy: c_int) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn sched_getscheduler(_pid: c_int) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sched_setscheduler(_pid: c_int, _policy: c_int, _p: *const sched_param) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sched_getparam(_pid: c_int, p: *mut sched_param) -> c_int { unsafe { (*p).sched_priority = 0 }; 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sched_setparam(_pid: c_int, _p: *const sched_param) -> c_int { 0 }

static CONCURRENCY: AtomicU32 = AtomicU32::new(0);
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn pthread_getconcurrency() -> c_int { CONCURRENCY.load(Ordering::Relaxed) as c_int }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn pthread_setconcurrency(n: c_int) -> c_int {
    if n < 0 { return EINVAL; }
    CONCURRENCY.store(n as u32, Ordering::Relaxed); 0
}

/// No `fork` on SexOS, so fork handlers never run.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn pthread_atfork(_pre: Option<extern "C" fn()>, _parent: Option<extern "C" fn()>, _child: Option<extern "C" fn()>) -> c_int { 0 }

/// Cancellation is not offered (threads end by returning or `pthread_exit`).
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn pthread_cancel(_th: pthread_t) -> c_int { ENOSYS }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_setcancelstate(_s: c_int, old: *mut c_int) -> c_int { if !old.is_null() { unsafe { *old = 0 } } 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_setcanceltype(_s: c_int, old: *mut c_int) -> c_int { if !old.is_null() { unsafe { *old = 0 } } 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn pthread_testcancel() {}

/// Thread names are not kept: an empty name.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_getname_np(_th: pthread_t, buf: *mut c_char, len: usize) -> c_int {
    if len == 0 { return crate::ERANGE; }
    unsafe { *buf = 0 }; 0
}

/// No per-thread CPU clock: the monotonic clock stands in (CLOCK_MONOTONIC).
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_getcpuclockid(_th: pthread_t, out: *mut c_int) -> c_int { unsafe { *out = 1 }; 0 }

// ── CPU sets: every worker may run on every core this program spreads over ─────

const CPUSET_BYTES: usize = 128;

unsafe fn fill_cores(size: usize, set: *mut u8) {
    let cores = crate::pthread::cores().max(1);
    unsafe { core::ptr::write_bytes(set, 0, size) };
    for c in 0..cores.min(size * 8) {
        unsafe { *set.add(c / 8) |= 1 << (c % 8) };
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_getaffinity_np(_th: pthread_t, size: usize, set: *mut c_void) -> c_int {
    unsafe { fill_cores(size, set.cast()) }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_setaffinity_np(_th: pthread_t, _size: usize, _set: *const c_void) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sched_getaffinity(_pid: c_int, size: usize, set: *mut c_void) -> c_int {
    unsafe { fill_cores(size, set.cast()) }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sched_setaffinity(_pid: c_int, _size: usize, _set: *const c_void) -> c_int { 0 }
/// musl's CPU_COUNT: the bits set in a CPU set.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn __sched_cpucount(size: usize, set: *const c_void) -> c_int {
    let b = unsafe { core::slice::from_raw_parts(set as *const u8, size.min(CPUSET_BYTES * 8)) };
    b.iter().map(|x| x.count_ones() as c_int).sum()
}
/// The core is not exposed to programs; 0 is a valid answer for a hint.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn sched_getcpu() -> c_int { 0 }

// ── barriers ─────────────────────────────────────────────────────────────────
// pthread_barrier_t (32 bytes in musl): [count, arrived, generation].

#[repr(C)] pub struct pthread_barrier_t { words: [u32; 8] }
#[repr(C)] pub struct pthread_barrierattr_t { value: c_uint }
pub const PTHREAD_BARRIER_SERIAL_THREAD: c_int = -1;

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_barrierattr_init(a: *mut pthread_barrierattr_t) -> c_int { unsafe { (*a).value = 0 }; 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_barrierattr_destroy(_a: *mut pthread_barrierattr_t) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_barrierattr_setpshared(a: *mut pthread_barrierattr_t, v: c_int) -> c_int {
    if !pshared_ok(v) { return EINVAL; }
    unsafe { (*a).value = v as c_uint }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_barrierattr_getpshared(a: *const pthread_barrierattr_t, out: *mut c_int) -> c_int {
    unsafe { *out = (*a).value as c_int }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_barrier_init(b: *mut pthread_barrier_t, _a: *const pthread_barrierattr_t, count: c_uint) -> c_int {
    if count == 0 { return EINVAL; }
    unsafe { (*b).words = [0; 8]; (*b).words[0] = count }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_barrier_destroy(_b: *mut pthread_barrier_t) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_barrier_wait(b: *mut pthread_barrier_t) -> c_int {
    let w = unsafe { &(*b).words };
    let (count, arrived, generation) = (w[0], atom(&w[1]), atom(&w[2]));
    let gen = generation.load(Ordering::Acquire);
    if arrived.fetch_add(1, Ordering::AcqRel) + 1 == count {
        arrived.store(0, Ordering::Relaxed);
        generation.fetch_add(1, Ordering::Release);
        wake(generation, u64::MAX);
        return PTHREAD_BARRIER_SERIAL_THREAD;
    }
    while generation.load(Ordering::Acquire) == gen { wait(generation, gen); }
    0
}

// ── spinlocks ────────────────────────────────────────────────────────────────

pub type pthread_spinlock_t = c_int;

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_spin_init(l: *mut pthread_spinlock_t, _pshared: c_int) -> c_int { unsafe { *l = 0 }; 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_spin_destroy(_l: *mut pthread_spinlock_t) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_spin_lock(l: *mut pthread_spinlock_t) -> c_int {
    let a = unsafe { &*(l as *const AtomicU32) };
    let mut round = 0u32;
    while a.compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
        // A holder may be descheduled: spin briefly, then let it run.
        if round < 128 { core::hint::spin_loop(); } else { sex_pdx::sys_yield(); }
        round = round.saturating_add(1);
    }
    0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_spin_trylock(l: *mut pthread_spinlock_t) -> c_int {
    let a = unsafe { &*(l as *const AtomicU32) };
    if a.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_ok() { 0 } else { EBUSY }
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_spin_unlock(l: *mut pthread_spinlock_t) -> c_int {
    unsafe { &*(l as *const AtomicU32) }.store(0, Ordering::Release); 0
}

// ── semaphores (unnamed) ─────────────────────────────────────────────────────
// sem_t (32 bytes in musl): [value, waiters].

#[repr(C)] pub struct sem_t { words: [u32; 8] }
const SEM_MAX: u32 = 0x7fff_ffff;

fn sem_fail(e: c_int) -> c_int { crate::set_errno(e); -1 }

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_init(s: *mut sem_t, _pshared: c_int, value: c_uint) -> c_int {
    if value > SEM_MAX { return sem_fail(EINVAL); }
    unsafe { (*s).words = [0; 8]; (*s).words[0] = value }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_destroy(_s: *mut sem_t) -> c_int { 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_trywait(s: *mut sem_t) -> c_int {
    let v = atom(unsafe { &(*s).words[0] });
    let mut cur = v.load(Ordering::Relaxed);
    while cur > 0 {
        match v.compare_exchange_weak(cur, cur - 1, Ordering::Acquire, Ordering::Relaxed) {
            Ok(_) => return 0,
            Err(now) => cur = now,
        }
    }
    sem_fail(crate::pthread::EAGAIN)
}
unsafe fn sem_wait_until(s: *mut sem_t, at: Option<*const timespec>) -> c_int {
    let (v, waiters) = unsafe { (atom(&(*s).words[0]), atom(&(*s).words[1])) };
    loop {
        let cur = v.load(Ordering::Relaxed);
        if cur > 0 {
            if v.compare_exchange_weak(cur, cur - 1, Ordering::Acquire, Ordering::Relaxed).is_ok() { return 0; }
            continue;
        }
        waiters.fetch_add(1, Ordering::AcqRel);
        let r = match at {
            None => { wait(v, 0); 0 }
            Some(at) => match left_ms(0, at) {
                None => -1,
                Some(ms) => { t::wait_for(v.as_ptr(), 0, ms); 0 }
            },
        };
        waiters.fetch_sub(1, Ordering::AcqRel);
        if r < 0 { return sem_fail(ETIMEDOUT); }
    }
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_wait(s: *mut sem_t) -> c_int { unsafe { sem_wait_until(s, None) } }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_timedwait(s: *mut sem_t, at: *const timespec) -> c_int { unsafe { sem_wait_until(s, Some(at)) } }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_post(s: *mut sem_t) -> c_int {
    let (v, waiters) = unsafe { (atom(&(*s).words[0]), atom(&(*s).words[1])) };
    if v.try_update(Ordering::Release, Ordering::Relaxed, |x| (x < SEM_MAX).then_some(x + 1)).is_err() {
        return sem_fail(75); // EOVERFLOW
    }
    if waiters.load(Ordering::Acquire) > 0 { wake(v, 1); }
    0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_getvalue(s: *mut sem_t, out: *mut c_int) -> c_int {
    unsafe { *out = atom(&(*s).words[0]).load(Ordering::Relaxed) as c_int }; 0
}
/// Named semaphores would be shared between programs: not offered.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_open(_name: *const c_char, _flags: c_int, _: ...) -> *mut sem_t {
    crate::set_errno(ENOSYS);
    core::ptr::null_mut()
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_close(_s: *mut sem_t) -> c_int { sem_fail(ENOSYS) }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sem_unlink(_name: *const c_char) -> c_int { sem_fail(ENOSYS) }

// ── signals: recorded, never delivered ─────────────────────────────────────────

/// musl's sigset_t: 1024 bits.
#[repr(C)] #[derive(Clone, Copy)] pub struct sigset_t { bits: [u64; 16] }
/// musl's struct sigaction on x86_64 (152 bytes): handler, mask, flags, restorer.
#[repr(C)] #[derive(Clone, Copy)] pub struct sigaction_t { handler: usize, mask: sigset_t, flags: c_int, restorer: usize }
const NSIG: usize = 65;
const EMPTY_ACTION: sigaction_t = sigaction_t { handler: 0, mask: sigset_t { bits: [0; 16] }, flags: 0, restorer: 0 };
static ACTIONS: crate::pthread::spin_lock::Lock = crate::pthread::spin_lock::Lock::new();
static mut ACTION: [sigaction_t; NSIG] = [EMPTY_ACTION; NSIG];
static mut MASK: sigset_t = sigset_t { bits: [0; 16] };

fn sig_ok(sig: c_int) -> bool { (1..NSIG as c_int).contains(&sig) }
fn bit(sig: c_int) -> (usize, u64) { let n = (sig - 1) as usize; (n / 64, 1 << (n % 64)) }

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigemptyset(s: *mut sigset_t) -> c_int { unsafe { (*s).bits = [0; 16] }; 0 }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigfillset(s: *mut sigset_t) -> c_int {
    unsafe { (*s).bits = [0; 16]; (*s).bits[0] = u64::MAX; (*s).bits[1] = 1 }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigaddset(s: *mut sigset_t, sig: c_int) -> c_int {
    if !sig_ok(sig) { return sem_fail(EINVAL); }
    let (i, m) = bit(sig);
    unsafe { (*s).bits[i] |= m }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigdelset(s: *mut sigset_t, sig: c_int) -> c_int {
    if !sig_ok(sig) { return sem_fail(EINVAL); }
    let (i, m) = bit(sig);
    unsafe { (*s).bits[i] &= !m }; 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigismember(s: *const sigset_t, sig: c_int) -> c_int {
    if !sig_ok(sig) { return sem_fail(EINVAL); }
    let (i, m) = bit(sig);
    (unsafe { (*s).bits[i] } & m != 0) as c_int
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigisemptyset(s: *const sigset_t) -> c_int { unsafe { (*s).bits.iter().all(|&b| b == 0) as c_int } }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigorset(d: *mut sigset_t, a: *const sigset_t, b: *const sigset_t) -> c_int {
    for i in 0..16 { unsafe { (*d).bits[i] = (*a).bits[i] | (*b).bits[i] } } 0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigandset(d: *mut sigset_t, a: *const sigset_t, b: *const sigset_t) -> c_int {
    for i in 0..16 { unsafe { (*d).bits[i] = (*a).bits[i] & (*b).bits[i] } } 0
}

/// Records the handler (so the next call reports it) and never calls it.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigaction(sig: c_int, new: *const sigaction_t, old: *mut sigaction_t) -> c_int {
    if !sig_ok(sig) || (!new.is_null() && (sig == 9 || sig == 19)) { return sem_fail(EINVAL); }
    let _held = ACTIONS.lock();
    let table = unsafe { &mut *core::ptr::addr_of_mut!(ACTION) };
    if !old.is_null() { unsafe { *old = table[sig as usize] }; }
    if !new.is_null() { table[sig as usize] = unsafe { *new }; }
    0
}

unsafe fn mask_change(how: c_int, set: *const sigset_t, old: *mut sigset_t) -> c_int {
    let _held = ACTIONS.lock();
    let mask = unsafe { &mut *core::ptr::addr_of_mut!(MASK) };
    if !old.is_null() { unsafe { *old = *mask }; }
    if set.is_null() { return 0; }
    for i in 0..16 {
        let b = unsafe { (*set).bits[i] };
        match how {
            0 => mask.bits[i] |= b,  // SIG_BLOCK
            1 => mask.bits[i] &= !b, // SIG_UNBLOCK
            2 => mask.bits[i] = b,   // SIG_SETMASK
            _ => return EINVAL,
        }
    }
    0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn pthread_sigmask(how: c_int, set: *const sigset_t, old: *mut sigset_t) -> c_int {
    unsafe { mask_change(how, set, old) }
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigprocmask(how: c_int, set: *const sigset_t, old: *mut sigset_t) -> c_int {
    match unsafe { mask_change(how, set, old) } { 0 => 0, e => sem_fail(e) }
}
/// Nothing is ever pending.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigpending(s: *mut sigset_t) -> c_int { unsafe { sigemptyset(s) } }
/// Waiting for a signal would wait forever: refused instead.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigsuspend(_s: *const sigset_t) -> c_int { sem_fail(ENOSYS) }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigwait(_s: *const sigset_t, _sig: *mut c_int) -> c_int { ENOSYS }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigtimedwait(_s: *const sigset_t, _info: *mut c_void, _at: *const timespec) -> c_int { sem_fail(ENOSYS) }

#[repr(C)] pub struct stack_t { sp: *mut c_void, flags: c_int, size: usize }
static mut ALTSTACK: stack_t = stack_t { sp: core::ptr::null_mut(), flags: 2, size: 0 }; // SS_DISABLE
/// Recorded (handlers never run, so it is never used).
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sigaltstack(new: *const stack_t, old: *mut stack_t) -> c_int {
    let _held = ACTIONS.lock();
    let cur = unsafe { &mut *core::ptr::addr_of_mut!(ALTSTACK) };
    unsafe {
        if !old.is_null() { *old = stack_t { sp: cur.sp, flags: cur.flags, size: cur.size }; }
        if !new.is_null() { *cur = stack_t { sp: (*new).sp, flags: (*new).flags, size: (*new).size }; }
    }
    0
}

/// `pthread_kill(th, 0)` asks whether the thread exists; real signals are refused.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn pthread_kill(th: pthread_t, sig: c_int) -> c_int {
    if th.is_null() { return 3; } // ESRCH
    if sig == 0 { 0 } else { ENOSYS }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signal_sets_and_records() {
        unsafe {
            let mut s = sigset_t { bits: [1; 16] };
            sigemptyset(&mut s);
            assert_eq!(sigisemptyset(&s), 1);
            sigaddset(&mut s, 2);
            sigaddset(&mut s, 64);
            assert_eq!(sigismember(&s, 2), 1);
            assert_eq!(sigismember(&s, 64), 1);
            assert_eq!(sigismember(&s, 3), 0);
            sigdelset(&mut s, 2);
            assert_eq!(sigismember(&s, 2), 0);
            let act = sigaction_t { handler: 0x1234, ..EMPTY_ACTION };
            let mut old = EMPTY_ACTION;
            assert_eq!(sigaction(15, &act, core::ptr::null_mut()), 0);
            assert_eq!(sigaction(15, core::ptr::null(), &mut old), 0);
            assert_eq!(old.handler, 0x1234);
            let mut prev = sigset_t { bits: [0; 16] };
            assert_eq!(pthread_sigmask(2, &s, &mut prev), 0);
            assert_eq!(pthread_sigmask(0, core::ptr::null(), &mut prev), 0);
            assert_eq!(sigismember(&prev, 64), 1);
            assert_eq!(core::mem::size_of::<sigaction_t>(), 152);
            assert_eq!(core::mem::size_of::<sem_t>(), 32);
            assert_eq!(core::mem::size_of::<pthread_barrier_t>(), 32);
        }
    }

    #[test]
    fn semaphore_counts() {
        unsafe {
            let mut s = sem_t { words: [9; 8] };
            assert_eq!(sem_init(&mut s, 0, 2), 0);
            assert_eq!(sem_trywait(&mut s), 0);
            assert_eq!(sem_wait(&mut s), 0);
            assert_eq!(sem_trywait(&mut s), -1);
            assert_eq!(sem_post(&mut s), 0);
            let mut v = 0;
            sem_getvalue(&mut s, &mut v);
            assert_eq!(v, 1);
            let mut l: pthread_spinlock_t = 0;
            pthread_spin_init(&mut l, 0);
            assert_eq!(pthread_spin_lock(&mut l), 0);
            assert_eq!(pthread_spin_trylock(&mut l), EBUSY);
            assert_eq!(pthread_spin_unlock(&mut l), 0);
            let set = [0xffu8, 0x0f, 0, 1];
            assert_eq!(__sched_cpucount(4, set.as_ptr().cast()), 13);
        }
    }
}
