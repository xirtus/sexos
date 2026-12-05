// SPDX-License-Identifier: GPL-3.0-only
//! The rest of `<string.h>`, `<strings.h>` and `<libgen.h>` that ported C and C++
//! libraries call (WebKit, Mesa, ICU, CPython, glib-free ports): the BSD and GNU
//! extensions musl also offers. Pure memory work, no system calls.
use crate::{c_char, c_int, c_void};
use core::ptr::null_mut;

unsafe fn len(s: *const c_char) -> usize {
    unsafe { crate::string::strnlen(s, usize::MAX) }
}

/// Appends at most `n` characters of `s` to `d`, then a terminator.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn strncat(d: *mut c_char, s: *const c_char, n: usize) -> *mut c_char {
    unsafe {
        let k = crate::string::strnlen(s, n);
        let end = d.add(len(d));
        core::ptr::copy_nonoverlapping(s, end, k);
        *end.add(k) = 0;
    }
    d
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn stpcpy(d: *mut c_char, s: *const c_char) -> *mut c_char {
    unsafe {
        let n = len(s);
        core::ptr::copy(s, d, n + 1);
        d.add(n)
    }
}

/// Copies at most `n` characters, pads with NULs to `n`; returns the end of the copy.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn stpncpy(d: *mut c_char, s: *const c_char, n: usize) -> *mut c_char {
    unsafe {
        let k = crate::string::strnlen(s, n);
        core::ptr::copy(s, d, k);
        core::ptr::write_bytes(d.add(k), 0, n - k);
        d.add(k)
    }
}

/// BSD: copies with truncation, always terminated when `size > 0`; returns `strlen(s)`.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn strlcpy(d: *mut c_char, s: *const c_char, size: usize) -> usize {
    let n = unsafe { len(s) };
    if size > 0 {
        let k = n.min(size - 1);
        unsafe {
            core::ptr::copy(s, d, k);
            *d.add(k) = 0;
        }
    }
    n
}

/// BSD: appends with truncation; returns the length it tried to make.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn strlcat(d: *mut c_char, s: *const c_char, size: usize) -> usize {
    let dl = unsafe { crate::string::strnlen(d, size) };
    if dl == size {
        return size + unsafe { len(s) };
    }
    dl + unsafe { strlcpy(d.add(dl), s, size - dl) }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn strchrnul(s: *const c_char, c: c_int) -> *mut c_char {
    let mut p = s;
    unsafe {
        while *p != 0 && *p as u8 != c as u8 {
            p = p.add(1);
        }
    }
    p as *mut c_char
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn strsep(sp: *mut *mut c_char, delim: *const c_char) -> *mut c_char {
    let s = unsafe { *sp };
    if s.is_null() {
        return null_mut();
    }
    let delims = unsafe { crate::stdio::c_str(delim) };
    let mut p = s;
    unsafe {
        loop {
            let c = *p as u8;
            if c == 0 {
                *sp = null_mut();
                break;
            }
            if delims.contains(&c) {
                *p = 0;
                *sp = p.add(1);
                break;
            }
            p = p.add(1);
        }
    }
    s
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn strcasestr(hay: *const c_char, needle: *const c_char) -> *mut c_char {
    let (h, n) = unsafe { (crate::stdio::c_str(hay), crate::stdio::c_str(needle)) };
    if n.is_empty() {
        return hay as *mut c_char;
    }
    match h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n)) {
        Some(i) => unsafe { hay.add(i) as *mut c_char },
        None => null_mut(),
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn memmem(hay: *const c_void, hl: usize, needle: *const c_void, nl: usize) -> *mut c_void {
    if nl == 0 {
        return hay as *mut c_void;
    }
    if nl > hl {
        return null_mut();
    }
    let h = unsafe { core::slice::from_raw_parts(hay as *const u8, hl) };
    let n = unsafe { core::slice::from_raw_parts(needle as *const u8, nl) };
    match h.windows(nl).position(|w| w == n) {
        Some(i) => unsafe { (hay as *const u8).add(i) as *mut c_void },
        None => null_mut(),
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn memrchr(s: *const c_void, c: c_int, n: usize) -> *mut c_void {
    let b = unsafe { core::slice::from_raw_parts(s as *const u8, n) };
    match b.iter().rposition(|&x| x == c as u8) {
        Some(i) => unsafe { (s as *const u8).add(i) as *mut c_void },
        None => null_mut(),
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn mempcpy(d: *mut c_void, s: *const c_void, n: usize) -> *mut c_void {
    unsafe {
        core::ptr::copy_nonoverlapping(s as *const u8, d as *mut u8, n);
        (d as *mut u8).add(n) as *mut c_void
    }
}

/// Copies up to and including the first `c`; returns the byte after it, or null.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn memccpy(d: *mut c_void, s: *const c_void, c: c_int, n: usize) -> *mut c_void {
    let (d, s) = (d as *mut u8, s as *const u8);
    for i in 0..n {
        unsafe {
            let b = *s.add(i);
            *d.add(i) = b;
            if b == c as u8 {
                return d.add(i + 1) as *mut c_void;
            }
        }
    }
    null_mut()
}

/// Zeroes memory in a way the compiler may not remove (keys, passwords).
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn explicit_bzero(d: *mut c_void, n: usize) {
    for i in 0..n {
        unsafe { core::ptr::write_volatile((d as *mut u8).add(i), 0) };
    }
    core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
}

/// Signals are never delivered on SexOS; the names are still given for messages.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn strsignal(sig: c_int) -> *mut c_char {
    const NAMES: [&[u8]; 32] = [
        b"Unknown signal\0", b"Hangup\0", b"Interrupt\0", b"Quit\0", b"Illegal instruction\0",
        b"Trace/breakpoint trap\0", b"Aborted\0", b"Bus error\0", b"Floating point exception\0",
        b"Killed\0", b"User defined signal 1\0", b"Segmentation fault\0", b"User defined signal 2\0",
        b"Broken pipe\0", b"Alarm clock\0", b"Terminated\0", b"Stack fault\0", b"Child process status\0",
        b"Continued\0", b"Stopped (signal)\0", b"Stopped\0", b"Stopped (tty input)\0",
        b"Stopped (tty output)\0", b"Urgent I/O condition\0", b"CPU time limit exceeded\0",
        b"File size limit exceeded\0", b"Virtual timer expired\0", b"Profiling timer expired\0",
        b"Window changed\0", b"I/O possible\0", b"Power failure\0", b"Bad system call\0",
    ];
    let i = if (0..32).contains(&sig) { sig as usize } else { 0 };
    NAMES[i].as_ptr() as *mut c_char
}

/// GNU version order: digit runs compare as numbers ("file9" < "file10").
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn strverscmp(a: *const c_char, b: *const c_char) -> c_int {
    let (a, b) = unsafe { (crate::stdio::c_str(a), crate::stdio::c_str(b)) };
    verscmp(a, b)
}

pub fn verscmp(a: &[u8], b: &[u8]) -> c_int {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let si = i;
            while i < a.len() && a[i].is_ascii_digit() { i += 1; }
            let sj = j;
            while j < b.len() && b[j].is_ascii_digit() { j += 1; }
            let (x, y) = (&a[si..i], &b[sj..j]);
            // GNU: a run with a leading zero (and more digits) is a fraction and sorts
            // before plain numbers; more leading zeros sort first ("000" < "00" < "01"
            // < "010" < "09" < "0" < "1" < "9" < "10").
            let frac = |r: &[u8]| r.len() > 1 && r[0] == b'0';
            let zeros = |r: &[u8]| r.iter().take_while(|&&c| c == b'0').count();
            let ord = match (frac(x), frac(y)) {
                (true, true) => zeros(y).cmp(&zeros(x)).then_with(|| x[zeros(x)..].cmp(&y[zeros(y)..])),
                (true, false) => core::cmp::Ordering::Less,
                (false, true) => core::cmp::Ordering::Greater,
                (false, false) => {
                    let (xt, yt) = (trim0(x), trim0(y));
                    xt.len().cmp(&yt.len()).then(xt.cmp(yt))
                }
            };
            if ord != core::cmp::Ordering::Equal {
                return ord as c_int;
            }
        } else {
            if a[i] != b[j] {
                return a[i] as c_int - b[j] as c_int;
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i) as c_int - (b.len() - j) as c_int
}

fn trim0(s: &[u8]) -> &[u8] {
    let k = s.iter().position(|&c| c != b'0').unwrap_or(s.len());
    &s[k..]
}

// ── <libgen.h> (POSIX forms: they may write into the path) ────────────────────

static mut DOT: [c_char; 2] = [b'.' as c_char, 0];

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn basename(path: *mut c_char) -> *mut c_char {
    if path.is_null() || unsafe { *path } == 0 {
        return core::ptr::addr_of_mut!(DOT) as *mut c_char;
    }
    let mut n = unsafe { len(path) };
    unsafe {
        while n > 1 && *path.add(n - 1) == b'/' as c_char { n -= 1; }
        *path.add(n) = 0;
        if n == 1 && *path == b'/' as c_char { return path; }
        let mut start = n;
        while start > 0 && *path.add(start - 1) != b'/' as c_char { start -= 1; }
        path.add(start)
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn dirname(path: *mut c_char) -> *mut c_char {
    if path.is_null() || unsafe { *path } == 0 {
        return core::ptr::addr_of_mut!(DOT) as *mut c_char;
    }
    let slash = |i: usize| unsafe { *path.add(i) == b'/' as c_char };
    let mut n = unsafe { len(path) } - 1;
    while slash(n) {
        if n == 0 { return path; }      // "/" or "///"
        n -= 1;
    }
    while !slash(n) {
        if n == 0 { return core::ptr::addr_of_mut!(DOT) as *mut c_char; }
        n -= 1;
    }
    while slash(n) {
        if n == 0 { break; }
        n -= 1;
    }
    unsafe { *path.add(n + 1) = 0 };
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::ffi::CString;

    #[test]
    fn version_order() {
        assert!(verscmp(b"file9", b"file10") < 0);
        assert!(verscmp(b"a2.10", b"a2.9") > 0);
        assert_eq!(verscmp(b"x1", b"x1"), 0);
        let order: [&[u8]; 9] = [b"000", b"00", b"01", b"010", b"09", b"0", b"1", b"9", b"10"];
        for w in order.windows(2) {
            assert!(verscmp(w[0], w[1]) < 0, "{:?} < {:?}", core::str::from_utf8(w[0]), core::str::from_utf8(w[1]));
        }
    }

    #[test]
    fn paths() {
        for (p, d, b) in [("/usr/lib/", "/usr", "lib"), ("usr", ".", "usr"), ("/", "/", "/"), ("a//b", "a", "b"), ("/a", "/", "a")] {
            let c = CString::new(p).unwrap().into_raw();
            let got = unsafe { crate::stdio::c_str(dirname(c)) };
            assert_eq!(got, d.as_bytes(), "dirname {p}");
            let c = CString::new(p).unwrap().into_raw();
            let got = unsafe { crate::stdio::c_str(basename(c)) };
            assert_eq!(got, b.as_bytes(), "basename {p}");
        }
    }

    #[test]
    fn copies() {
        let mut buf = [0 as c_char; 8];
        let s = CString::new("hello world").unwrap();
        assert_eq!(unsafe { strlcpy(buf.as_mut_ptr(), s.as_ptr(), 8) }, 11);
        assert_eq!(unsafe { crate::stdio::c_str(buf.as_ptr()) }, b"hello w");
        let mut buf = [0 as c_char; 12];
        let a = CString::new("ab").unwrap();
        unsafe { strncat(stpcpy(buf.as_mut_ptr(), a.as_ptr()), s.as_ptr(), 3) };
        assert_eq!(unsafe { crate::stdio::c_str(buf.as_ptr()) }, b"abhel");
        let hay = b"abcabcd";
        let r = unsafe { memmem(hay.as_ptr().cast(), 7, b"cd".as_ptr().cast(), 2) };
        assert_eq!(r as usize - hay.as_ptr() as usize, 5);
        let r = unsafe { memrchr(hay.as_ptr().cast(), b'a' as c_int, 7) };
        assert_eq!(r as usize - hay.as_ptr() as usize, 3);
    }
}
