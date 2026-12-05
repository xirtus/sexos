// SPDX-License-Identifier: GPL-3.0-only
//! More of `<stdlib.h>`, `<inttypes.h>`, `<ctype.h>` and `<getopt.h>` for ported
//! libraries and tools: `random`, the `drand48` family, `qsort_r`, `getopt_long`.
//! Pure computation over the program's memory.
use crate::{c_char, c_int, c_long, c_uint, c_void};
use core::ptr::null_mut;

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn atoll(s: *const c_char) -> i64 {
    unsafe { crate::stdlib::strtoll(s, null_mut(), 10) }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn strtoimax(s: *const c_char, end: *mut *mut c_char, base: c_int) -> i64 {
    unsafe { crate::stdlib::strtoll(s, end, base) }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn strtoumax(s: *const c_char, end: *mut *mut c_char, base: c_int) -> u64 {
    unsafe { crate::stdlib::strtoull(s, end, base) }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn imaxabs(x: i64) -> i64 { x.wrapping_abs() }

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn isblank(c: c_int) -> c_int { (c == b' ' as c_int || c == b'\t' as c_int) as c_int }

/// No load figures on SexOS: the call fails, as POSIX allows.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn getloadavg(_out: *mut f64, _n: c_int) -> c_int { -1 }

// ── random numbers ─────────────────────────────────────────────────────────────
// Not for secrets: those come from `getentropy`/`getrandom`.

static RANDOM: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0x853c_49e6_748f_ea9b);

fn pcg_step(state: u64) -> (u64, u32) {
    let next = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
    let x = (((state >> 18) ^ state) >> 27) as u32;
    let rot = (state >> 59) as u32;
    (next, x.rotate_right(rot))
}

/// `random`: 31 bits, shared by all threads.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn random() -> c_long {
    use core::sync::atomic::Ordering;
    let mut out = 0;
    let _ = RANDOM.try_update(Ordering::Relaxed, Ordering::Relaxed, |s| {
        let (next, x) = pcg_step(s);
        out = x;
        Some(next)
    });
    (out >> 1) as c_long
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub extern "C" fn srandom(seed: c_uint) {
    RANDOM.store(pcg_step(seed as u64 ^ 0x853c_49e6_748f_ea9b).0, core::sync::atomic::Ordering::Relaxed);
}

/// `rand_r`: the whole state is the caller's `unsigned`.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn rand_r(seed: *mut c_uint) -> c_int {
    // musl's tempering of a 32-bit LCG.
    let mut x = unsafe { *seed };
    x = x.wrapping_mul(1103515245).wrapping_add(12345);
    unsafe { *seed = x };
    let mut y = x;
    y ^= y >> 11;
    y ^= y << 7 & 0x9D2C_5680;
    y ^= y << 15 & 0xEFC6_0000;
    y ^= y >> 18;
    (y / 2) as c_int
}

// The 48-bit generator of POSIX (`X(n+1) = (a X(n) + c) mod 2^48`), state as three
// 16-bit words, as every libc keeps it.
static mut SEED48: [u16; 7] = [0x330e, 0xabcd, 0x1234, 0xe66d, 0xdeec, 0x5, 0xb];

fn lcg48(x: &mut [u16; 3], params: &[u16; 7]) -> u64 {
    let a = params[3] as u64 | (params[4] as u64) << 16 | (params[5] as u64) << 32;
    let c = params[6] as u64;
    let v = x[0] as u64 | (x[1] as u64) << 16 | (x[2] as u64) << 32;
    let n = (a.wrapping_mul(v).wrapping_add(c)) & 0xffff_ffff_ffff;
    *x = [n as u16, (n >> 16) as u16, (n >> 32) as u16];
    n
}

unsafe fn global_state() -> (&'static mut [u16; 3], &'static [u16; 7]) {
    let all = unsafe { &mut *core::ptr::addr_of_mut!(SEED48) };
    let params: &'static [u16; 7] = unsafe { &*(all as *const [u16; 7]) };
    let x: &'static mut [u16; 3] = unsafe { &mut *(all.as_mut_ptr() as *mut [u16; 3]) };
    (x, params)
}

fn to_double(n: u64) -> f64 { n as f64 / (1u64 << 48) as f64 }

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn erand48(x: *mut u16) -> f64 {
    let (_, p) = unsafe { global_state() };
    to_double(lcg48(unsafe { &mut *(x as *mut [u16; 3]) }, p))
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn drand48() -> f64 {
    let (x, p) = unsafe { global_state() };
    to_double(lcg48(x, p))
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn nrand48(x: *mut u16) -> c_long {
    let (_, p) = unsafe { global_state() };
    (lcg48(unsafe { &mut *(x as *mut [u16; 3]) }, p) >> 17) as c_long
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn lrand48() -> c_long {
    let (x, p) = unsafe { global_state() };
    (lcg48(x, p) >> 17) as c_long
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn jrand48(x: *mut u16) -> c_long {
    let (_, p) = unsafe { global_state() };
    (lcg48(unsafe { &mut *(x as *mut [u16; 3]) }, p) >> 16) as i32 as c_long
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn mrand48() -> c_long {
    let (x, p) = unsafe { global_state() };
    (lcg48(x, p) >> 16) as i32 as c_long
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn srand48(seed: c_long) {
    let s = unsafe { &mut *core::ptr::addr_of_mut!(SEED48) };
    *s = [0x330e, seed as u16, (seed >> 16) as u16, 0xe66d, 0xdeec, 0x5, 0xb];
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn seed48(new: *mut u16) -> *mut u16 {
    static mut OLD: [u16; 3] = [0; 3];
    let s = unsafe { &mut *core::ptr::addr_of_mut!(SEED48) };
    unsafe {
        OLD = [s[0], s[1], s[2]];
        s[..3].copy_from_slice(core::slice::from_raw_parts(new, 3));
        s[3..].copy_from_slice(&[0xe66d, 0xdeec, 0x5, 0xb]);
        core::ptr::addr_of_mut!(OLD) as *mut u16
    }
}
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn lcong48(p: *mut u16) {
    let s = unsafe { &mut *core::ptr::addr_of_mut!(SEED48) };
    s.copy_from_slice(unsafe { core::slice::from_raw_parts(p, 7) });
}

// ── qsort_r (GNU argument order: the context comes last) ─────────────────────

type CompareR = unsafe extern "C" fn(*const c_void, *const c_void, *mut c_void) -> c_int;

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn qsort_r(base: *mut c_void, count: usize, size: usize, cmp: CompareR, ctx: *mut c_void) {
    if count < 2 || size == 0 {
        return;
    }
    let base = base.cast::<u8>();
    let at = |i: usize| unsafe { base.add(i * size) };
    let swap = |a: *mut u8, b: *mut u8| unsafe { core::ptr::swap_nonoverlapping(a, b, size) };
    let sift = |mut root: usize, end: usize| loop {
        let mut child = 2 * root + 1;
        if child >= end { break; }
        if child + 1 < end && unsafe { cmp(at(child).cast(), at(child + 1).cast(), ctx) } < 0 { child += 1; }
        if unsafe { cmp(at(root).cast(), at(child).cast(), ctx) } >= 0 { break; }
        swap(at(root), at(child));
        root = child;
    };
    for start in (0..count / 2).rev() { sift(start, count); }
    for end in (1..count).rev() {
        swap(at(0), at(end));
        sift(0, end);
    }
}

// ── getopt, getopt_long, getopt_long_only ─────────────────────────────────────

#[allow(non_upper_case_globals)]
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub static mut optarg: *mut c_char = null_mut();
#[allow(non_upper_case_globals)]
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub static mut optind: c_int = 1;
#[allow(non_upper_case_globals)]
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub static mut opterr: c_int = 1;
#[allow(non_upper_case_globals)]
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub static mut optopt: c_int = 0;
/// Position inside a group of short options ("-abc"); 0 when between words.
static mut NEXTCHAR: usize = 0;

#[repr(C)]
pub struct option {
    pub name: *const c_char,
    pub has_arg: c_int,
    pub flag: *mut c_int,
    pub val: c_int,
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn getopt(argc: c_int, argv: *const *mut c_char, opts: *const c_char) -> c_int {
    unsafe { parse(argc, argv, opts, null_mut(), null_mut(), false) }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn getopt_long(argc: c_int, argv: *const *mut c_char, opts: *const c_char, longs: *const option, index: *mut c_int) -> c_int {
    unsafe { parse(argc, argv, opts, longs, index, false) }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn getopt_long_only(argc: c_int, argv: *const *mut c_char, opts: *const c_char, longs: *const option, index: *mut c_int) -> c_int {
    unsafe { parse(argc, argv, opts, longs, index, true) }
}

fn complain(what: &[u8], name: &[u8]) {
    if unsafe { opterr } != 0 {
        let mut line = alloc::vec::Vec::with_capacity(what.len() + name.len());
        line.extend_from_slice(what);
        line.extend_from_slice(name);
        crate::log(&line);
    }
}

/// POSIX order (stops at the first word that is not an option), with GNU long
/// options; `optind = 0` restarts, as glibc and musl allow.
unsafe fn parse(argc: c_int, argv: *const *mut c_char, opts: *const c_char, longs: *const option, index: *mut c_int, long_only: bool) -> c_int {
    use crate::stdio::c_str;
    unsafe {
        if optind == 0 {
            optind = 1;
            NEXTCHAR = 0;
        }
        optarg = null_mut();
        let mut spec = c_str(opts);
        if let Some((&b'+' | &b'-', rest)) = spec.split_first() { spec = rest; }
        let colon = spec.first() == Some(&b':');
        if optind >= argc { return -1; }
        let word_ptr = *argv.add(optind as usize);
        if word_ptr.is_null() { return -1; }
        let word = c_str(word_ptr);
        if NEXTCHAR == 0 {
            if word.len() < 2 || word[0] != b'-' { return -1; }
            if word == b"--" {
                optind += 1;
                return -1;
            }
            let is_long = word.starts_with(b"--") || long_only && !longs.is_null();
            if is_long && !longs.is_null() {
                let body = if word.starts_with(b"--") { &word[2..] } else { &word[1..] };
                let (name, value) = match body.iter().position(|&c| c == b'=') {
                    Some(i) => (&body[..i], Some(i)),
                    None => (body, None),
                };
                // Exact match first, then a unique prefix.
                let mut found = None;
                let mut matches = 0;
                let mut k = 0;
                while !(*longs.add(k)).name.is_null() {
                    let n = c_str((*longs.add(k)).name);
                    if n == name { found = Some(k); matches = 1; break; }
                    if n.starts_with(name) { found = Some(k); matches += 1; }
                    k += 1;
                }
                if matches == 1 {
                    let o = &*longs.add(found.unwrap());
                    optind += 1;
                    if let Some(i) = value {
                        if o.has_arg == 0 {
                            complain(b"option does not take an argument: ", name);
                            optopt = o.val;
                            return b'?' as c_int;
                        }
                        let prefix = if word.starts_with(b"--") { 2 } else { 1 };
                        optarg = word_ptr.add(prefix + i + 1);
                    } else if o.has_arg == 1 {
                        if optind >= argc {
                            complain(b"option requires an argument: ", name);
                            optopt = o.val;
                            return if colon { b':' } else { b'?' } as c_int;
                        }
                        optarg = *argv.add(optind as usize);
                        optind += 1;
                    }
                    if !index.is_null() { *index = found.unwrap() as c_int; }
                    if !o.flag.is_null() {
                        *o.flag = o.val;
                        return 0;
                    }
                    return o.val;
                }
                if word.starts_with(b"--") || matches > 1 {
                    complain(if matches > 1 { b"ambiguous option: " } else { b"unrecognized option: " }, name);
                    optind += 1;
                    optopt = 0;
                    return b'?' as c_int;
                }
                // getopt_long_only: "-x" that is no long option falls back to short ones.
            }
            NEXTCHAR = 1;
        }
        let c = word[NEXTCHAR];
        NEXTCHAR += 1;
        let at_end = NEXTCHAR >= word.len();
        let pos = spec.iter().position(|&s| s == c && s != b':');
        let Some(pos) = pos else {
            optopt = c as c_int;
            complain(b"invalid option: -", &[c]);
            if at_end { optind += 1; NEXTCHAR = 0; }
            return b'?' as c_int;
        };
        let takes = spec.get(pos + 1) == Some(&b':');
        let optional = takes && spec.get(pos + 2) == Some(&b':');
        if takes {
            if !at_end {
                optarg = word_ptr.add(NEXTCHAR);
            } else if !optional {
                if optind + 1 >= argc {
                    optind += 1;
                    NEXTCHAR = 0;
                    optopt = c as c_int;
                    complain(b"option requires an argument: -", &[c]);
                    return if colon { b':' } else { b'?' } as c_int;
                }
                optarg = *argv.add(optind as usize + 1);
                optind += 1;
            }
            optind += 1;
            NEXTCHAR = 0;
        } else if at_end {
            optind += 1;
            NEXTCHAR = 0;
        }
        c as c_int
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::ffi::CString;
    use alloc::vec::Vec;

    fn argv(words: &[&str]) -> Vec<*mut c_char> {
        let mut v: Vec<*mut c_char> = words.iter().map(|w| CString::new(*w).unwrap().into_raw()).collect();
        v.push(null_mut());
        v
    }

    #[test]
    fn short_and_long_options() {
        // One test owns the getopt globals (tests in one binary share them).
        unsafe {
            let a = argv(&["prog", "-ab", "-o", "out", "-ffile", "--level=3", "--verb", "rest"]);
            let opts = CString::new("abo:f:").unwrap();
            let mut flag = 0;
            let longs = [
                option { name: c"level".as_ptr(), has_arg: 1, flag: null_mut(), val: b'l' as c_int },
                option { name: c"verbose".as_ptr(), has_arg: 0, flag: &mut flag, val: 7 },
                option { name: core::ptr::null(), has_arg: 0, flag: null_mut(), val: 0 },
            ];
            optind = 0;
            let mut seen = Vec::new();
            loop {
                let c = getopt_long(a.len() as c_int - 1, a.as_ptr(), opts.as_ptr(), longs.as_ptr(), null_mut());
                if c == -1 { break; }
                let arg = if optarg.is_null() { Vec::new() } else { crate::stdio::c_str(optarg).to_vec() };
                seen.push((c, arg));
            }
            assert_eq!(seen, [
                (b'a' as c_int, b"".to_vec()), (b'b' as c_int, b"".to_vec()), (b'o' as c_int, b"out".to_vec()),
                (b'f' as c_int, b"file".to_vec()), (b'l' as c_int, b"3".to_vec()), (0, b"".to_vec()),
            ]);
            assert_eq!(flag, 7);
            assert_eq!(*core::ptr::addr_of!(optind), 7, "stops at the first plain word");
            opterr = 0;
            let a = argv(&["prog", "-x", "-o"]);
            optind = 0;
            assert_eq!(getopt(3, a.as_ptr(), c":o:".as_ptr()), b'?' as c_int);
            assert_eq!(*core::ptr::addr_of!(optopt), b'x' as c_int);
            assert_eq!(getopt(3, a.as_ptr(), c":o:".as_ptr()), b':' as c_int);
            assert_eq!(getopt(3, a.as_ptr(), c":o:".as_ptr()), -1);
        }
    }

    #[test]
    fn generators() {
        unsafe {
            srand48(1);
            let d = drand48();
            assert!((0.0..1.0).contains(&d));
            // glibc and musl: srand48(1) then lrand48() gives 89400484.
            srand48(1);
            assert_eq!(lrand48(), 89400484);
            let mut s = 1u32;
            let a = rand_r(&mut s);
            let mut t = 1u32;
            assert_eq!(rand_r(&mut t), a, "rand_r depends only on its seed");
            assert!(random() >= 0);
        }
    }

    unsafe extern "C" fn by_key(a: *const c_void, b: *const c_void, ctx: *mut c_void) -> c_int {
        let sign = unsafe { *(ctx as *const i32) };
        unsafe { ((*a.cast::<i32>()).cmp(&*b.cast::<i32>()) as i32 * sign) as c_int }
    }

    #[test]
    fn sort_with_context() {
        let mut v: Vec<i32> = (0..300).map(|i| (i * 37) % 101).collect();
        let mut want = v.clone();
        want.sort();
        want.reverse();
        let mut sign = -1i32;
        unsafe { qsort_r(v.as_mut_ptr().cast(), v.len(), 4, by_key, (&mut sign as *mut i32).cast()) };
        assert_eq!(v, want);
    }
}
