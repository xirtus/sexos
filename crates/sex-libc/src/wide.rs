// SPDX-License-Identifier: GPL-3.0-only
//! The rest of `<stdlib.h>`, `<ctype.h>` and `<wchar.h>` that libc++'s headers call
//! inline: integer division records, ASCII tests, the narrow/wide one-character
//! conversions, wide searches and wide number parsing, and the `long double` parsers.
//! The sysroot's headers mark anything sex-libc lacks as unavailable
//! (scripts/sysroot_headers.py); these are the ones C++ cannot do without.
use crate::locale::wchar_t;
use crate::{c_char, c_int, c_long};

#[repr(C)]
pub struct div_t { pub quot: c_int, pub rem: c_int }
#[repr(C)]
pub struct ldiv_t { pub quot: c_long, pub rem: c_long }
#[repr(C)]
pub struct lldiv_t { pub quot: i64, pub rem: i64 }

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn div(n: c_int, d: c_int) -> div_t { div_t { quot: n / d, rem: n % d } }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn ldiv(n: c_long, d: c_long) -> ldiv_t { ldiv_t { quot: n / d, rem: n % d } }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn lldiv(n: i64, d: i64) -> lldiv_t { lldiv_t { quot: n / d, rem: n % d } }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn imaxdiv(n: i64, d: i64) -> lldiv_t { lldiv(n, d) }

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn isascii(c: c_int) -> c_int { (c as u32 & !0x7f == 0) as c_int }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn toascii(c: c_int) -> c_int { c & 0x7f }

const WEOF: u32 = u32::MAX;
/// The C locale is UTF-8: a single byte is a whole character only below 0x80.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn btowc(c: c_int) -> u32 { if (0..0x80).contains(&c) { c as u32 } else { WEOF } }
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn wctob(c: u32) -> c_int { if c < 0x80 { c as c_int } else { -1 } }

unsafe fn wlen(s: *const wchar_t) -> usize { let mut n = 0; while unsafe { *s.add(n) } != 0 { n += 1; } n }
unsafe fn wslice<'a>(s: *const wchar_t) -> &'a [wchar_t] { unsafe { core::slice::from_raw_parts(s, wlen(s)) } }

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn wcsstr(hay: *const wchar_t, needle: *const wchar_t) -> *mut wchar_t {
    let (h, n) = unsafe { (wslice(hay), wslice(needle)) };
    if n.is_empty() { return hay as *mut wchar_t; }
    match h.windows(n.len()).position(|w| w == n) {
        Some(i) => unsafe { hay.add(i) as *mut wchar_t },
        None => core::ptr::null_mut(),
    }
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn wcspbrk(s: *const wchar_t, set: *const wchar_t) -> *mut wchar_t {
    let (h, set) = unsafe { (wslice(s), wslice(set)) };
    match h.iter().position(|c| set.contains(c)) {
        Some(i) => unsafe { s.add(i) as *mut wchar_t },
        None => core::ptr::null_mut(),
    }
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn wcsspn(s: *const wchar_t, set: *const wchar_t) -> usize {
    let (h, set) = unsafe { (wslice(s), wslice(set)) };
    h.iter().take_while(|c| set.contains(c)).count()
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn wcscspn(s: *const wchar_t, set: *const wchar_t) -> usize {
    let (h, set) = unsafe { (wslice(s), wslice(set)) };
    h.iter().take_while(|c| !set.contains(c)).count()
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn wmemcmp(a: *const wchar_t, b: *const wchar_t, n: usize) -> c_int {
    for i in 0..n {
        let (x, y) = unsafe { (*a.add(i), *b.add(i)) };
        if x != y { return if x < y { -1 } else { 1 }; }
    }
    0
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn wmemcpy(d: *mut wchar_t, s: *const wchar_t, n: usize) -> *mut wchar_t {
    unsafe { core::ptr::copy_nonoverlapping(s, d, n) }; d
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn wmemmove(d: *mut wchar_t, s: *const wchar_t, n: usize) -> *mut wchar_t {
    unsafe { core::ptr::copy(s, d, n) }; d
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn wmemset(d: *mut wchar_t, c: wchar_t, n: usize) -> *mut wchar_t {
    for i in 0..n { unsafe { *d.add(i) = c } } d
}

/// A wide number (ASCII digits, signs, `x`, `.`, `e`, `inf`, `nan`) copied narrow, so
/// the narrow parser can read it; returns the narrow copy's length.
unsafe fn narrow(s: *const wchar_t, out: &mut [c_char; 128]) -> usize {
    let mut n = 0;
    while n < out.len() - 1 {
        let c = unsafe { *s.add(n) };
        if !(1..128).contains(&c) { break; }
        out[n] = c as c_char;
        n += 1;
    }
    out[n] = 0;
    n
}
macro_rules! wide_number {
    ($name:ident, $narrow:path, $ty:ty $(, $base:ident)?) => {
        #[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
        pub unsafe extern "C" fn $name(s: *const wchar_t, end: *mut *mut wchar_t $(, $base: c_int)?) -> $ty {
            let mut buf = [0 as c_char; 128];
            unsafe { narrow(s, &mut buf) };
            let mut stop: *mut c_char = core::ptr::null_mut();
            let v = unsafe { $narrow(buf.as_ptr(), &mut stop $(, $base)?) };
            if !end.is_null() { unsafe { *end = s.add(stop.offset_from(buf.as_ptr()) as usize) as *mut wchar_t }; }
            v
        }
    };
}
unsafe extern "C" {
    fn strtoll(s: *const c_char, end: *mut *mut c_char, base: c_int) -> i64;
    fn strtoull(s: *const c_char, end: *mut *mut c_char, base: c_int) -> u64;
    fn strtoul(s: *const c_char, end: *mut *mut c_char, base: c_int) -> u64;
    fn strtof(s: *const c_char, end: *mut *mut c_char) -> f32;
}
wide_number!(wcstoll, strtoll, i64, base);
wide_number!(wcstoull, strtoull, u64, base);
wide_number!(wcstoul, strtoul, u64, base);
wide_number!(wcstof, strtof, f32);

// `long double` is the x87 80-bit type, returned in st(0); Rust has no such type. These
// parse as `double` (53 bits of the 64) and widen it on the x87 stack.
#[cfg(any(target_os = "none", target_os = "hermit"))]
core::arch::global_asm!(
    ".globl strtold", ".type strtold,@function", "strtold:",
    "sub rsp, 8", "call {strtod}", "movsd qword ptr [rsp], xmm0", "fld qword ptr [rsp]", "add rsp, 8", "ret",
    ".size strtold, . - strtold",
    ".globl wcstold", ".type wcstold,@function", "wcstold:",
    "sub rsp, 8", "call {wcstod}", "movsd qword ptr [rsp], xmm0", "fld qword ptr [rsp]", "add rsp, 8", "ret",
    ".size wcstold, . - wcstold",
    strtod = sym crate::stdlib::strtod,
    wcstod = sym crate::locale::wcstod,
);
