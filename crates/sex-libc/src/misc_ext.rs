// SPDX-License-Identifier: GPL-3.0-only
//! `<strings.h>` leftovers, the rest of `<wctype.h>`, and C11 `<threads.h>` (a thin
//! layer over `pthread.rs`, as in musl).
use crate::pthread as p;
use crate::{c_char, c_int, c_long, c_void};

macro_rules! export {
    ($($item:item)*) => { $( #[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)] $item )* };
}

export! {
    pub unsafe extern "C" fn bzero(d: *mut c_void, n: usize) { unsafe { core::ptr::write_bytes(d as *mut u8, 0, n) } }
    pub unsafe extern "C" fn bcopy(s: *const c_void, d: *mut c_void, n: usize) { unsafe { core::ptr::copy(s as *const u8, d as *mut u8, n) } }
    pub extern "C" fn ffs(x: c_int) -> c_int { if x == 0 { 0 } else { x.trailing_zeros() as c_int + 1 } }
    pub extern "C" fn ffsl(x: c_long) -> c_int { if x == 0 { 0 } else { x.trailing_zeros() as c_int + 1 } }
    pub extern "C" fn ffsll(x: i64) -> c_int { if x == 0 { 0 } else { x.trailing_zeros() as c_int + 1 } }
    pub unsafe extern "C" fn index(s: *const c_char, c: c_int) -> *mut c_char { unsafe { crate::string::strchr(s, c) } }
    pub unsafe extern "C" fn rindex(s: *const c_char, c: c_int) -> *mut c_char { unsafe { crate::string::strrchr(s, c) } }
}

// ── <wctype.h>: Unicode classes from Rust's char tables ───────────────────────

fn wide(c: u32, test: fn(char) -> bool) -> c_int { char::from_u32(c).is_some_and(test) as c_int }

export! {
    pub extern "C" fn iswblank(c: u32) -> c_int { (c == 0x20 || c == 0x09 || char::from_u32(c).is_some_and(|ch| ch != '\u{a0}' && ch != '\u{2007}' && ch != '\u{202f}' && ch.is_whitespace() && !matches!(ch, '\n'..='\r' | '\u{85}' | '\u{2028}' | '\u{2029}'))) as c_int }
    pub extern "C" fn iswcntrl(c: u32) -> c_int { wide(c, char::is_control) }
    pub extern "C" fn iswdigit(c: u32) -> c_int { (b'0' as u32..=b'9' as u32).contains(&c) as c_int }
    pub extern "C" fn iswxdigit(c: u32) -> c_int { wide(c, |ch| ch.is_ascii_hexdigit()) }
    pub extern "C" fn iswprint(c: u32) -> c_int { wide(c, |ch| !ch.is_control() && !matches!(ch, '\u{2028}' | '\u{2029}' | '\u{fff9}'..='\u{fffb}')) }
    pub extern "C" fn iswgraph(c: u32) -> c_int { (iswprint(c) != 0 && !char::from_u32(c).is_some_and(char::is_whitespace)) as c_int }
    pub extern "C" fn towlower(c: u32) -> u32 { simple_case(c, true) }
    pub extern "C" fn towupper(c: u32) -> u32 { simple_case(c, false) }
}

/// One-to-one case mapping (C's towlower/towupper cannot grow a string).
fn simple_case(c: u32, lower: bool) -> u32 {
    let Some(ch) = char::from_u32(c) else { return c };
    let it: &mut dyn Iterator<Item = char> = if lower { &mut ch.to_lowercase() } else { &mut ch.to_uppercase() };
    match (it.next(), it.next()) {
        (Some(one), None) => one as u32,
        _ => c,
    }
}

const CLASSES: [&[u8]; 12] = [b"alnum", b"alpha", b"blank", b"cntrl", b"digit", b"graph", b"lower", b"print", b"punct", b"space", b"upper", b"xdigit"];

export! {
    /// A class handle is its index + 1 (0 = unknown class).
    pub unsafe extern "C" fn wctype(name: *const c_char) -> usize {
        let n = unsafe { crate::stdio::c_str(name) };
        CLASSES.iter().position(|c| *c == n).map_or(0, |i| i + 1)
    }
    pub extern "C" fn iswctype(c: u32, class: usize) -> c_int {
        use crate::locale as l;
        match class {
            1 => l::iswalnum(c), 2 => l::iswalpha(c), 3 => iswblank(c), 4 => iswcntrl(c),
            5 => iswdigit(c), 6 => iswgraph(c), 7 => l::iswlower(c), 8 => iswprint(c),
            9 => l::iswpunct(c), 10 => l::iswspace(c), 11 => l::iswupper(c), 12 => iswxdigit(c),
            _ => 0,
        }
    }
    /// Mappings: 1 tolower, 2 toupper.
    pub unsafe extern "C" fn wctrans(name: *const c_char) -> usize {
        match unsafe { crate::stdio::c_str(name) } { b"tolower" => 1, b"toupper" => 2, _ => 0 }
    }
    pub extern "C" fn towctrans(c: u32, t: usize) -> u32 { match t { 1 => towlower(c), 2 => towupper(c), _ => c } }
}

// ── C11 <threads.h> over pthreads ────────────────────────────────────────────
// thrd_success 0, thrd_busy 1, thrd_error 2, thrd_nomem 3, thrd_timedout 4.

fn thrd(r: c_int) -> c_int {
    match r { 0 => 0, p::EBUSY => 1, p::ETIMEDOUT => 4, crate::ENOMEM | p::EAGAIN => 3, _ => 2 }
}
type ThrdStart = unsafe extern "C" fn(*mut c_void) -> c_int;

export! {
    pub unsafe extern "C" fn thrd_create(out: *mut p::pthread_t, f: ThrdStart, arg: *mut c_void) -> c_int {
        // The C11 start returns int: carried through the pointer-sized result.
        let start: unsafe extern "C" fn(*mut c_void) -> *mut c_void = unsafe { core::mem::transmute(f) };
        thrd(unsafe { p::pthread_create(out, core::ptr::null(), start, arg) })
    }
    pub extern "C" fn thrd_current() -> p::pthread_t { p::pthread_self() }
    pub extern "C" fn thrd_equal(a: p::pthread_t, b: p::pthread_t) -> c_int { p::pthread_equal(a, b) }
    pub unsafe extern "C" fn thrd_detach(t: p::pthread_t) -> c_int { thrd(unsafe { p::pthread_detach(t) }) }
    pub unsafe extern "C" fn thrd_join(t: p::pthread_t, res: *mut c_int) -> c_int {
        let mut out = core::ptr::null_mut();
        let r = unsafe { p::pthread_join(t, &mut out) };
        if r == 0 && !res.is_null() { unsafe { *res = out as usize as c_int } }
        thrd(r)
    }
    pub unsafe extern "C" fn thrd_exit(res: c_int) -> ! { unsafe { p::pthread_exit(res as usize as *mut c_void) } }
    pub extern "C" fn thrd_yield() { p::sched_yield(); }
    pub unsafe extern "C" fn thrd_sleep(d: *const crate::time::timespec, _rem: *mut crate::time::timespec) -> c_int {
        let ns = unsafe { (*d).tv_sec as u64 * 1_000_000_000 + (*d).tv_nsec as u64 };
        let ms = ns.div_ceil(1_000_000);
        static NEVER: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
        if ms > 0 { sex_pdx::program_threads::wait_for(NEVER.as_ptr(), 0, ms); }
        0
    }
    /// mtx_plain 0, mtx_recursive 1, mtx_timed 2.
    pub unsafe extern "C" fn mtx_init(m: *mut p::pthread_mutex_t, kind: c_int) -> c_int {
        let attr = p::pthread_mutexattr_t { kind: if kind & 1 != 0 { p::PTHREAD_MUTEX_RECURSIVE as u32 } else { 0 } };
        thrd(unsafe { p::pthread_mutex_init(m, &attr) })
    }
    pub unsafe extern "C" fn mtx_lock(m: *mut p::pthread_mutex_t) -> c_int { thrd(unsafe { p::pthread_mutex_lock(m) }) }
    pub unsafe extern "C" fn mtx_trylock(m: *mut p::pthread_mutex_t) -> c_int { thrd(unsafe { p::pthread_mutex_trylock(m) }) }
    pub unsafe extern "C" fn mtx_timedlock(m: *mut p::pthread_mutex_t, at: *const crate::time::timespec) -> c_int { thrd(unsafe { crate::pthread_ext::pthread_mutex_timedlock(m, at) }) }
    pub unsafe extern "C" fn mtx_unlock(m: *mut p::pthread_mutex_t) -> c_int { thrd(unsafe { p::pthread_mutex_unlock(m) }) }
    pub unsafe extern "C" fn mtx_destroy(m: *mut p::pthread_mutex_t) { unsafe { p::pthread_mutex_destroy(m) }; }
    pub unsafe extern "C" fn cnd_init(c: *mut p::pthread_cond_t) -> c_int { thrd(unsafe { p::pthread_cond_init(c, core::ptr::null()) }) }
    pub unsafe extern "C" fn cnd_signal(c: *mut p::pthread_cond_t) -> c_int { thrd(unsafe { p::pthread_cond_signal(c) }) }
    pub unsafe extern "C" fn cnd_broadcast(c: *mut p::pthread_cond_t) -> c_int { thrd(unsafe { p::pthread_cond_broadcast(c) }) }
    pub unsafe extern "C" fn cnd_wait(c: *mut p::pthread_cond_t, m: *mut p::pthread_mutex_t) -> c_int { thrd(unsafe { p::pthread_cond_wait(c, m) }) }
    pub unsafe extern "C" fn cnd_timedwait(c: *mut p::pthread_cond_t, m: *mut p::pthread_mutex_t, at: *const crate::time::timespec) -> c_int { thrd(unsafe { p::pthread_cond_timedwait(c, m, at) }) }
    pub unsafe extern "C" fn cnd_destroy(c: *mut p::pthread_cond_t) { unsafe { p::pthread_cond_destroy(c) }; }
    pub unsafe extern "C" fn tss_create(k: *mut p::pthread_key_t, dtor: Option<unsafe extern "C" fn(*mut c_void)>) -> c_int { thrd(unsafe { p::pthread_key_create(k, dtor) }) }
    pub unsafe extern "C" fn tss_delete(k: p::pthread_key_t) { unsafe { p::pthread_key_delete(k) }; }
    pub unsafe extern "C" fn tss_get(k: p::pthread_key_t) -> *mut c_void { unsafe { p::pthread_getspecific(k) } }
    pub unsafe extern "C" fn tss_set(k: p::pthread_key_t, v: *mut c_void) -> c_int { thrd(unsafe { p::pthread_setspecific(k, v) }) }
    pub unsafe extern "C" fn call_once(flag: *mut p::pthread_once_t, f: unsafe extern "C" fn()) { unsafe { p::pthread_once(flag, f) }; }
    /// C11 timespec_get with TIME_UTC (1).
    pub unsafe extern "C" fn timespec_get(ts: *mut crate::time::timespec, base: c_int) -> c_int {
        if base != 1 { return 0; }
        unsafe { crate::time::clock_gettime(0, ts) };
        base
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bits_and_classes() {
        assert_eq!(ffs(0), 0);
        assert_eq!(ffs(8), 4);
        assert_eq!(ffsll(1 << 40), 41);
        assert_eq!(towupper('ß' as u32), 'ß' as u32, "no one-to-one upper case");
        assert_eq!(towlower('Ä' as u32), 'ä' as u32);
        assert_eq!(iswblank(' ' as u32), 1);
        assert_eq!(iswblank('\n' as u32), 0);
        let cls = unsafe { wctype(c"digit".as_ptr()) };
        assert_eq!(iswctype('7' as u32, cls), 1);
        assert_eq!(iswctype('x' as u32, cls), 0);
        assert_eq!(unsafe { wctype(c"nope".as_ptr()) }, 0);
    }
}
