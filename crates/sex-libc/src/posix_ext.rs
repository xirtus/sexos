// SPDX-License-Identifier: GPL-3.0-only
//! More of the POSIX layer for ordinary programs (x86_64-sex-std.json): the calls
//! ported engines make at start-up and in their utility code (WebKit's WTF and
//! bmalloc, Mesa's util, ICU, CPython): `mincore`, `getrusage`, `getline`, `uname`,
//! the user and group records, `readv`/`writev`, `scandir`, `err`/`warn`.
//!
//! SexOS has no users ids, no root and no process groups: a program runs with the
//! grants of its run (Collar decides), so the ids below are one fixed ordinary user,
//! never 0. File modes do not exist either: mode changes are accepted and do nothing.
use crate::posix::{FILE, fgetc};
use crate::stdio::{c_str, Va};
use crate::{c_char, c_int, c_long, c_void, set_errno, EINVAL, ENOSYS};
use alloc::vec::Vec;
use core::ffi::VaList;
use core::ptr::null_mut;

const PAGE: usize = 4096;
/// The one user every program runs as (not root: SexOS has none).
pub const UID: u32 = 1000;

// ── memory ─────────────────────────────────────────────────────────────────

/// Every page a program can address is resident (heap and maps are committed when
/// made), so each byte of `vec` is 1. libpas and WebKit's scavenger ask.
#[no_mangle]
pub unsafe extern "C" fn mincore(addr: *mut c_void, len: usize, vec: *mut u8) -> c_int {
    if addr as usize % PAGE != 0 { set_errno(EINVAL); return -1; }
    let pages = len.div_ceil(PAGE);
    unsafe { core::ptr::write_bytes(vec, 1, pages) };
    0
}

#[no_mangle]
pub extern "C" fn getpagesize() -> c_int { PAGE as c_int }

// ── resources ───────────────────────────────────────────────────────────────

#[repr(C)]
pub struct timeval { pub tv_sec: i64, pub tv_usec: i64 }
/// musl's struct rusage: two times, then fourteen counters and reserved words.
#[repr(C)]
pub struct rusage { pub ru_utime: timeval, pub ru_stime: timeval, pub counters: [c_long; 14], reserved: [c_long; 16] }

/// RUSAGE_SELF/THREAD: the program's time so far counts as user time (the system
/// does not split it); RUSAGE_CHILDREN: nothing. Counters are 0.
#[no_mangle]
pub unsafe extern "C" fn getrusage(who: c_int, out: *mut rusage) -> c_int {
    if !(-1..=1).contains(&who) { set_errno(EINVAL); return -1; }
    unsafe { core::ptr::write_bytes(out, 0, 1) };
    if who != -1 {
        let mut ts = crate::time::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { crate::time::clock_gettime(1, &mut ts) };
        unsafe { (*out).ru_utime = timeval { tv_sec: ts.tv_sec, tv_usec: ts.tv_nsec as i64 / 1000 } };
    }
    0
}

#[repr(C)]
pub struct rlimit { pub rlim_cur: u64, pub rlim_max: u64 }
const RLIM_INFINITY: u64 = u64::MAX;

/// Limits come from the program's grants, not from these numbers: each answers
/// "unlimited", except the open-file count (the descriptor table) and the stack.
#[no_mangle]
pub unsafe extern "C" fn getrlimit(what: c_int, out: *mut rlimit) -> c_int {
    const RLIMIT_STACK: c_int = 3;
    const RLIMIT_NOFILE: c_int = 7;
    let v = match what {
        RLIMIT_STACK => 8 << 20,
        RLIMIT_NOFILE => 1024,
        0..=15 => RLIM_INFINITY,
        _ => { set_errno(EINVAL); return -1; }
    };
    unsafe { *out = rlimit { rlim_cur: v, rlim_max: v } };
    0
}
#[no_mangle]
pub unsafe extern "C" fn setrlimit(what: c_int, _new: *const rlimit) -> c_int {
    if !(0..=15).contains(&what) { set_errno(EINVAL); return -1; }
    0
}
#[no_mangle]
pub extern "C" fn getpriority(_which: c_int, _who: u32) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn setpriority(_which: c_int, _who: u32, _prio: c_int) -> c_int { 0 }
#[no_mangle]
pub extern "C" fn nice(inc: c_int) -> c_int { inc.clamp(-20, 19) }

#[no_mangle]
pub extern "C" fn get_nprocs() -> c_int { crate::pthread::cores().max(1) as c_int }
#[no_mangle]
pub extern "C" fn get_nprocs_conf() -> c_int { get_nprocs() }

// ── who and where ─────────────────────────────────────────────────────────────

#[no_mangle] pub extern "C" fn getuid() -> u32 { UID }
#[no_mangle] pub extern "C" fn geteuid() -> u32 { UID }
#[no_mangle] pub extern "C" fn getgid() -> u32 { UID }
#[no_mangle] pub extern "C" fn getegid() -> u32 { UID }
#[no_mangle] pub extern "C" fn issetugid() -> c_int { 0 }
#[no_mangle] pub extern "C" fn getppid() -> c_int { 0 }
#[no_mangle] pub extern "C" fn getpgrp() -> c_int { unsafe { crate::posix_process::getpid() } }
#[no_mangle] pub extern "C" fn getsid(_pid: c_int) -> c_int { unsafe { crate::posix_process::getpid() } }
#[no_mangle] pub extern "C" fn gettid() -> c_int { unsafe { crate::posix_process::getpid() } }
#[no_mangle]
pub unsafe extern "C" fn getgroups(size: c_int, list: *mut u32) -> c_int {
    if size > 0 { unsafe { *list = UID } }
    1
}
/// Changing identity is Collar's job (scoped grants), never a program's.
#[no_mangle] pub extern "C" fn setuid(_id: u32) -> c_int { set_errno(1); -1 }
#[no_mangle] pub extern "C" fn setgid(_id: u32) -> c_int { set_errno(1); -1 }
#[no_mangle] pub extern "C" fn seteuid(id: u32) -> c_int { if id == UID { 0 } else { set_errno(1); -1 } }
#[no_mangle] pub extern "C" fn setegid(id: u32) -> c_int { if id == UID { 0 } else { set_errno(1); -1 } }
/// No file modes on SexOS: the mask is kept for programs that read it back.
static mut UMASK: u32 = 0o022;
#[no_mangle]
pub unsafe extern "C" fn umask(mask: u32) -> u32 { unsafe { core::mem::replace(&mut *core::ptr::addr_of_mut!(UMASK), mask & 0o777) } }
#[no_mangle] pub unsafe extern "C" fn chmod(_p: *const c_char, _m: u32) -> c_int { 0 }
#[no_mangle] pub unsafe extern "C" fn fchmod(_fd: c_int, _m: u32) -> c_int { 0 }
#[no_mangle] pub unsafe extern "C" fn fchmodat(_d: c_int, _p: *const c_char, _m: u32, _f: c_int) -> c_int { 0 }
#[no_mangle] pub unsafe extern "C" fn chown(_p: *const c_char, _u: u32, _g: u32) -> c_int { 0 }
#[no_mangle] pub unsafe extern "C" fn fchown(_fd: c_int, _u: u32, _g: u32) -> c_int { 0 }
#[no_mangle] pub unsafe extern "C" fn lchown(_p: *const c_char, _u: u32, _g: u32) -> c_int { 0 }

fn env_or(name: &[u8], fallback: &'static [u8]) -> Vec<u8> {
    let mut key = name.to_vec();
    key.push(0);
    let v = unsafe { crate::getenv(key.as_ptr().cast()) };
    let mut out = if v.is_null() { fallback.to_vec() } else { unsafe { c_str(v) }.to_vec() };
    out.push(0);
    out
}

#[repr(C)]
pub struct passwd { pw_name: *mut c_char, pw_passwd: *mut c_char, pw_uid: u32, pw_gid: u32, pw_gecos: *mut c_char, pw_dir: *mut c_char, pw_shell: *mut c_char }
#[repr(C)]
pub struct group { gr_name: *mut c_char, gr_passwd: *mut c_char, gr_gid: u32, gr_mem: *mut *mut c_char }

/// The one user: name from USER (else "sexos"), home from HOME (else "/").
struct Me { name: Vec<u8>, home: Vec<u8> }
fn me() -> Me { Me { name: env_or(b"USER", b"sexos"), home: env_or(b"HOME", b"/") } }
const SHELL: &[u8] = b"/bin/qlue\0";
const EMPTY: &[u8] = b"\0";

/// Copies `parts` into `buf` (NUL-ended each); their addresses, or None if it is short.
unsafe fn pack<const N: usize>(buf: *mut c_char, len: usize, parts: [&[u8]; N]) -> Option<[*mut c_char; N]> {
    let mut at = 0;
    let mut out = [null_mut(); N];
    for (i, p) in parts.iter().enumerate() {
        if at + p.len() > len { return None; }
        unsafe { core::ptr::copy_nonoverlapping(p.as_ptr(), buf.add(at).cast(), p.len()) };
        out[i] = unsafe { buf.add(at) };
        at += p.len();
    }
    Some(out)
}

unsafe fn fill_pw(pw: *mut passwd, buf: *mut c_char, len: usize, m: &Me) -> c_int {
    let Some([name, empty, home, shell]) = (unsafe { pack(buf, len, [&m.name, EMPTY, &m.home, SHELL]) }) else { return crate::ERANGE };
    unsafe { *pw = passwd { pw_name: name, pw_passwd: empty, pw_uid: UID, pw_gid: UID, pw_gecos: empty, pw_dir: home, pw_shell: shell } };
    0
}

static mut PW: passwd = passwd { pw_name: null_mut(), pw_passwd: null_mut(), pw_uid: 0, pw_gid: 0, pw_gecos: null_mut(), pw_dir: null_mut(), pw_shell: null_mut() };
static mut PW_BUF: [c_char; 1024] = [0; 1024];

#[no_mangle]
pub unsafe extern "C" fn getpwuid_r(uid: u32, pw: *mut passwd, buf: *mut c_char, len: usize, out: *mut *mut passwd) -> c_int {
    unsafe { *out = null_mut() };
    if uid != UID { return 0; }
    let r = unsafe { fill_pw(pw, buf, len, &me()) };
    if r == 0 { unsafe { *out = pw } }
    r
}
#[no_mangle]
pub unsafe extern "C" fn getpwnam_r(name: *const c_char, pw: *mut passwd, buf: *mut c_char, len: usize, out: *mut *mut passwd) -> c_int {
    unsafe { *out = null_mut() };
    let m = me();
    if unsafe { c_str(name) } != &m.name[..m.name.len() - 1] { return 0; }
    let r = unsafe { fill_pw(pw, buf, len, &m) };
    if r == 0 { unsafe { *out = pw } }
    r
}
#[no_mangle]
pub unsafe extern "C" fn getpwuid(uid: u32) -> *mut passwd {
    let mut out = null_mut();
    unsafe { getpwuid_r(uid, core::ptr::addr_of_mut!(PW), core::ptr::addr_of_mut!(PW_BUF).cast(), 1024, &mut out) };
    out
}
#[no_mangle]
pub unsafe extern "C" fn getpwnam(name: *const c_char) -> *mut passwd {
    let mut out = null_mut();
    unsafe { getpwnam_r(name, core::ptr::addr_of_mut!(PW), core::ptr::addr_of_mut!(PW_BUF).cast(), 1024, &mut out) };
    out
}
#[no_mangle]
pub unsafe extern "C" fn getlogin() -> *mut c_char {
    let pw = unsafe { getpwuid(UID) };
    if pw.is_null() { null_mut() } else { unsafe { (*pw).pw_name } }
}
#[no_mangle]
pub unsafe extern "C" fn getlogin_r(buf: *mut c_char, len: usize) -> c_int {
    let m = me();
    if m.name.len() > len { return crate::ERANGE; }
    unsafe { core::ptr::copy_nonoverlapping(m.name.as_ptr(), buf.cast(), m.name.len()) };
    0
}

static mut GR: group = group { gr_name: null_mut(), gr_passwd: null_mut(), gr_gid: 0, gr_mem: null_mut() };
static mut GR_MEM: [*mut c_char; 2] = [null_mut(); 2];
static mut GR_BUF: [c_char; 512] = [0; 512];
#[no_mangle]
pub unsafe extern "C" fn getgrgid(gid: u32) -> *mut group {
    if gid != UID { return null_mut(); }
    let m = me();
    unsafe {
        let Some([name, empty]) = pack(core::ptr::addr_of_mut!(GR_BUF).cast(), 512, [&m.name, EMPTY]) else { return null_mut() };
        GR_MEM = [name, null_mut()];
        GR = group { gr_name: name, gr_passwd: empty, gr_gid: UID, gr_mem: core::ptr::addr_of_mut!(GR_MEM).cast() };
        core::ptr::addr_of_mut!(GR)
    }
}
#[no_mangle]
pub unsafe extern "C" fn getgrnam(name: *const c_char) -> *mut group {
    let m = me();
    if unsafe { c_str(name) } != &m.name[..m.name.len() - 1] { return null_mut(); }
    unsafe { getgrgid(UID) }
}

#[repr(C)]
pub struct utsname { sysname: [c_char; 65], nodename: [c_char; 65], release: [c_char; 65], version: [c_char; 65], machine: [c_char; 65], domainname: [c_char; 65] }

fn put65(field: &mut [c_char; 65], text: &[u8]) {
    let n = text.len().min(64);
    for (d, s) in field.iter_mut().zip(text[..n].iter()) { *d = *s as c_char; }
    field[n] = 0;
}

/// "SexOS" with the host name from HOSTNAME (else "sexos").
#[no_mangle]
pub unsafe extern "C" fn uname(u: *mut utsname) -> c_int {
    let u = unsafe { &mut *u };
    let host = env_or(b"HOSTNAME", b"sexos");
    put65(&mut u.sysname, b"SexOS");
    put65(&mut u.nodename, &host[..host.len() - 1]);
    put65(&mut u.release, env!("CARGO_PKG_VERSION").as_bytes());
    put65(&mut u.version, b"SexOS");
    put65(&mut u.machine, b"x86_64");
    put65(&mut u.domainname, b"");
    0
}
#[no_mangle]
pub unsafe extern "C" fn gethostname(buf: *mut c_char, len: usize) -> c_int {
    let host = env_or(b"HOSTNAME", b"sexos");
    if host.len() > len { set_errno(36); return -1; } // ENAMETOOLONG
    unsafe { core::ptr::copy_nonoverlapping(host.as_ptr(), buf.cast(), host.len()) };
    0
}

// ── scatter/gather ──────────────────────────────────────────────────────────

#[repr(C)]
pub struct iovec { pub iov_base: *mut c_void, pub iov_len: usize }

#[no_mangle]
pub unsafe extern "C" fn readv(fd: c_int, iov: *const iovec, count: c_int) -> isize {
    let mut total = 0isize;
    for i in 0..count.max(0) as usize {
        let v = unsafe { &*iov.add(i) };
        let n = unsafe { crate::posix::read(fd, v.iov_base, v.iov_len) };
        if n < 0 { return if total > 0 { total } else { n }; }
        total += n;
        if (n as usize) < v.iov_len { break; }
    }
    total
}
#[no_mangle]
pub unsafe extern "C" fn writev(fd: c_int, iov: *const iovec, count: c_int) -> isize {
    // One write when it fits a page or two: keeps lines whole on a terminal or pipe.
    let parts = unsafe { core::slice::from_raw_parts(iov, count.max(0) as usize) };
    let size: usize = parts.iter().map(|v| v.iov_len).sum();
    if size <= 2 * PAGE {
        let mut joined = Vec::with_capacity(size);
        for v in parts { joined.extend_from_slice(unsafe { core::slice::from_raw_parts(v.iov_base as *const u8, v.iov_len) }); }
        return unsafe { crate::posix::write(fd, joined.as_ptr().cast(), joined.len()) };
    }
    let mut total = 0isize;
    for v in parts {
        let n = unsafe { crate::posix::write(fd, v.iov_base, v.iov_len) };
        if n < 0 { return if total > 0 { total } else { n }; }
        total += n;
        if (n as usize) < v.iov_len { break; }
    }
    total
}
#[no_mangle]
pub unsafe extern "C" fn preadv(fd: c_int, iov: *const iovec, count: c_int, mut offset: i64) -> isize {
    let mut total = 0isize;
    for i in 0..count.max(0) as usize {
        let v = unsafe { &*iov.add(i) };
        let n = unsafe { crate::posix::pread(fd, v.iov_base, v.iov_len, offset) };
        if n < 0 { return if total > 0 { total } else { n }; }
        total += n;
        offset += n as i64;
        if (n as usize) < v.iov_len { break; }
    }
    total
}
#[no_mangle]
pub unsafe extern "C" fn pwritev(fd: c_int, iov: *const iovec, count: c_int, mut offset: i64) -> isize {
    let mut total = 0isize;
    for i in 0..count.max(0) as usize {
        let v = unsafe { &*iov.add(i) };
        let n = unsafe { crate::posix::pwrite(fd, v.iov_base, v.iov_len, offset) };
        if n < 0 { return if total > 0 { total } else { n }; }
        total += n;
        offset += n as i64;
        if (n as usize) < v.iov_len { break; }
    }
    total
}

// ── lines and formatted text ─────────────────────────────────────────────────

/// Reads up to and including `delim` into a `malloc` buffer that grows as needed.
#[no_mangle]
pub unsafe extern "C" fn getdelim(line: *mut *mut c_char, cap: *mut usize, delim: c_int, f: *mut FILE) -> isize {
    if line.is_null() || cap.is_null() || f.is_null() { set_errno(EINVAL); return -1; }
    let mut n = 0usize;
    loop {
        let c = unsafe { fgetc(f) };
        if c < 0 { break; }
        unsafe {
            if (*line).is_null() || n + 2 > *cap {
                let want = (n + 2).max(*cap * 2).max(128);
                let grown = crate::mem::realloc((*line).cast(), want);
                if grown.is_null() { set_errno(crate::ENOMEM); return -1; }
                *line = grown.cast();
                *cap = want;
            }
            *(*line).add(n) = c as c_char;
        }
        n += 1;
        if c == delim { break; }
    }
    if n == 0 { return -1; }
    unsafe { *(*line).add(n) = 0 };
    n as isize
}
#[no_mangle]
pub unsafe extern "C" fn getline(line: *mut *mut c_char, cap: *mut usize, f: *mut FILE) -> isize {
    unsafe { getdelim(line, cap, b'\n' as c_int, f) }
}

#[no_mangle]
pub unsafe extern "C" fn asprintf(out: *mut *mut c_char, fmt: *const c_char, args: ...) -> c_int {
    unsafe { crate::stdio::vasprintf(out, fmt, args) }
}

/// `err`/`warn` family (BSD): "message: error text" on standard error.
unsafe fn warn_line(fmt: *const c_char, ap: Option<VaList>, with_errno: bool) {
    let e = unsafe { *crate::__errno_location() };
    let mut text: Vec<u8> = Vec::new();
    struct Grow<'a>(&'a mut Vec<u8>);
    impl crate::format::Sink for Grow<'_> { fn put(&mut self, b: &[u8]) { self.0.extend_from_slice(b) } }
    if !fmt.is_null() {
        if let Some(mut ap) = ap {
            crate::format::format(unsafe { c_str(fmt) }, &mut Va(&mut ap), &mut Grow(&mut text));
        }
        if with_errno { text.extend_from_slice(b": "); }
    }
    if with_errno { text.extend_from_slice(unsafe { c_str(crate::string::strerror(e)) }); }
    crate::log(&text);
}
#[no_mangle] pub unsafe extern "C" fn vwarn(fmt: *const c_char, ap: VaList) { unsafe { warn_line(fmt, Some(ap), true) } }
#[no_mangle] pub unsafe extern "C" fn vwarnx(fmt: *const c_char, ap: VaList) { unsafe { warn_line(fmt, Some(ap), false) } }
#[no_mangle] pub unsafe extern "C" fn warn(fmt: *const c_char, args: ...) { unsafe { warn_line(fmt, Some(args), true) } }
#[no_mangle] pub unsafe extern "C" fn warnx(fmt: *const c_char, args: ...) { unsafe { warn_line(fmt, Some(args), false) } }
#[no_mangle] pub unsafe extern "C" fn verr(code: c_int, fmt: *const c_char, ap: VaList) -> ! { unsafe { warn_line(fmt, Some(ap), true); crate::posix::exit(code) } }
#[no_mangle] pub unsafe extern "C" fn verrx(code: c_int, fmt: *const c_char, ap: VaList) -> ! { unsafe { warn_line(fmt, Some(ap), false); crate::posix::exit(code) } }
#[no_mangle] pub unsafe extern "C" fn err(code: c_int, fmt: *const c_char, args: ...) -> ! { unsafe { warn_line(fmt, Some(args), true); crate::posix::exit(code) } }
#[no_mangle] pub unsafe extern "C" fn errx(code: c_int, fmt: *const c_char, args: ...) -> ! { unsafe { warn_line(fmt, Some(args), false); crate::posix::exit(code) } }

// ── temporary folders ────────────────────────────────────────────────────────

static TEMP: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0x9e37_79b9);

#[no_mangle]
pub unsafe extern "C" fn mkdtemp(template: *mut c_char) -> *mut c_char {
    let len = unsafe { c_str(template) }.len();
    let name = unsafe { core::slice::from_raw_parts_mut(template.cast::<u8>(), len) };
    if len < 6 || name[len - 6..].iter().any(|&b| b != b'X') { set_errno(EINVAL); return null_mut(); }
    for _ in 0..100 {
        let mut ts = crate::time::timespec { tv_sec: 0, tv_nsec: 0 };
        unsafe { crate::time::clock_gettime(1, &mut ts) };
        let n = TEMP.fetch_add(0x9e37_79b9, core::sync::atomic::Ordering::Relaxed) ^ (ts.tv_nsec as u64) << 7;
        for (i, b) in name[len - 6..].iter_mut().enumerate() { *b = b"0123456789abcdefghijklmnopqrstuv"[((n >> (5 * i)) & 31) as usize]; }
        if unsafe { crate::posix::mkdir(template, 0o700) } == 0 { return template; }
        if unsafe { *crate::__errno_location() } != 17 { return null_mut(); }
    }
    null_mut()
}
#[no_mangle]
pub unsafe extern "C" fn mkostemp(template: *mut c_char, _flags: c_int) -> c_int { unsafe { crate::posix::mkstemp(template) } }

// ── folder listings ───────────────────────────────────────────────────────────

type DirentFilter = Option<unsafe extern "C" fn(*const c_void) -> c_int>;
type DirentCompare = Option<unsafe extern "C" fn(*mut *const c_void, *mut *const c_void) -> c_int>;
/// musl's struct dirent: d_name starts at byte 19.
const NAME_AT: usize = 19;

#[no_mangle]
pub unsafe extern "C" fn alphasort(a: *mut *const c_void, b: *mut *const c_void) -> c_int {
    unsafe { crate::string::strcoll((*a as *const u8).add(NAME_AT).cast(), (*b as *const u8).add(NAME_AT).cast()) }
}
#[no_mangle]
pub unsafe extern "C" fn versionsort(a: *mut *const c_void, b: *mut *const c_void) -> c_int {
    unsafe { crate::string_ext::strverscmp((*a as *const u8).add(NAME_AT).cast(), (*b as *const u8).add(NAME_AT).cast()) }
}

/// The entries of `path` that `filter` keeps, each copied to `malloc` memory, sorted.
#[no_mangle]
pub unsafe extern "C" fn scandir(path: *const c_char, out: *mut *mut *mut c_void, filter: DirentFilter, compare: DirentCompare) -> c_int {
    let dir = unsafe { crate::posix::opendir(path) };
    if dir.is_null() { return -1; }
    let mut list: Vec<*mut c_void> = Vec::new();
    loop {
        let e = unsafe { crate::posix::readdir(dir) };
        if e.is_null() { break; }
        if let Some(f) = filter { if unsafe { f(e) } == 0 { continue; } }
        let reclen = u16::from_le_bytes(unsafe { [*(e as *const u8).add(16), *(e as *const u8).add(17)] }) as usize;
        let size = reclen.max(NAME_AT + unsafe { c_str((e as *const u8).add(NAME_AT).cast()) }.len() + 1);
        let copy = unsafe { crate::mem::malloc(size) };
        if copy.is_null() { break; }
        unsafe { core::ptr::copy_nonoverlapping(e as *const u8, copy as *mut u8, size) };
        list.push(copy);
    }
    unsafe { crate::posix::closedir(dir) };
    if let Some(cmp) = compare {
        list.sort_by(|a, b| {
            let (mut x, mut y) = (*a as *const c_void, *b as *const c_void);
            unsafe { cmp(&mut x, &mut y) }.cmp(&0)
        });
    }
    let n = list.len();
    let arr = unsafe { crate::mem::malloc(n.max(1) * core::mem::size_of::<*mut c_void>()) } as *mut *mut c_void;
    if arr.is_null() { set_errno(crate::ENOMEM); return -1; }
    unsafe { core::ptr::copy_nonoverlapping(list.as_ptr(), arr, n); *out = arr; }
    n as c_int
}

// ── refused with a reason (no such thing on SexOS) ───────────────────────────

/// No `fork`: programs start programs with `posix_spawn` (sex_app::launch).
#[no_mangle] pub extern "C" fn fork() -> c_int { set_errno(ENOSYS); -1 }
#[no_mangle] pub extern "C" fn vfork() -> c_int { set_errno(ENOSYS); -1 }
/// Named pipes and device nodes are not files on SexOS.
#[no_mangle] pub unsafe extern "C" fn mkfifo(_p: *const c_char, _m: u32) -> c_int { set_errno(ENOSYS); -1 }
#[no_mangle] pub unsafe extern "C" fn mknod(_p: *const c_char, _m: u32, _d: u64) -> c_int { set_errno(ENOSYS); -1 }
/// No links on sexfs yet.
#[no_mangle] pub unsafe extern "C" fn readlink(_p: *const c_char, _b: *mut c_char, _n: usize) -> isize { set_errno(EINVAL); -1 }
#[no_mangle] pub unsafe extern "C" fn symlink(_a: *const c_char, _b: *const c_char) -> c_int { set_errno(ENOSYS); -1 }
#[no_mangle] pub unsafe extern "C" fn link(_a: *const c_char, _b: *const c_char) -> c_int { set_errno(ENOSYS); -1 }
