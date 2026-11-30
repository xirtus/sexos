// SPDX-License-Identifier: GPL-3.0-only
//! Host runtime glue for LLVM 22.1.8 tools (`clang`, `llvm-ar`) on `x86_64-sex-std.json`.
//!
//! `crates/sex-std` and `crates/sex-libc` already provide the C/POSIX guest layer inside
//! the program's own folder and authority grants. This wrapper crate supplies the small
//! remaining musl/Unix surface `libLLVMSupport` and `libc++` reference (`sigaction` no-ops,
//! `getrlimit`/`getrusage`, `uname`, `realpath`, `statvfs`, `strerror_r`, `writev`/`readv`,
//! `wait4`, `__cxa_thread_atexit`) without touching `crates/sex-libc` or `crates/sex-std`.
#![allow(clippy::missing_safety_doc)]
#![allow(non_camel_case_types)]

pub use sex_libc;
pub use sex_std;

use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CString};

/// Runs an LLVM tool `main(argc, argv)` with an explicit `argv[0]` tool name (since
/// `x86_64-sex-std` seeds `std::env::args()` element 0 as `"program"`, whereas `llvm-ar`
/// and `clang` inspect `argv[0]` to select driver mode).
pub fn run_llvm_tool(
    default_argv0: &str,
    entry: unsafe extern "C" fn(c_int, *mut *mut c_char) -> c_int,
) -> ! {
    #[cfg(target_os = "hermit")]
    {
        std::hint::black_box(unix_shims::touch_all());
        let mut raw_args: Vec<String> = std::env::args().collect();
        if raw_args.is_empty() {
            raw_args.push(default_argv0.to_string());
        } else {
            raw_args[0] = default_argv0.to_string();
        }
        let c_args: Vec<CString> = raw_args
            .into_iter()
            .map(|a| CString::new(a).unwrap_or_default())
            .collect();
        let mut argv: Vec<*mut c_char> = c_args.iter().map(|s| s.as_ptr() as *mut c_char).collect();
        argv.push(core::ptr::null_mut());
        // `sex_libc::posix::run` seeds `environ`, calls `sex_libc::cxx::run_constructors()`,
        // invokes `entry(argc, argv)`, and flushes/exits cleanly via `sex_libc::posix::exit`.
        sex_libc::posix::run(entry, &mut argv)
    }
    #[cfg(not(target_os = "hermit"))]
    {
        let _ = (default_argv0, entry);
        eprintln!("llvm-sexos-host is built for x86_64-sex-std.json");
        std::process::exit(1);
    }
}

#[cfg(target_os = "hermit")]
mod unix_shims {
    use super::*;
    use core::ffi::CStr;

    const EINVAL: c_int = 22;
    const ENOENT: c_int = 2;
    const ENOSYS: c_int = 38;
    const ERANGE: c_int = 34;
    const ESRCH: c_int = 3;
    const PATH_MAX: usize = 4096;

    unsafe fn set_errno(e: c_int) {
        unsafe { *sex_libc::__errno_location() = e };
    }

    extern "C" {
        fn sys_readv(fd: i32, iov: *const c_void, count: usize) -> isize;
        fn sys_writev(fd: i32, iov: *const c_void, count: usize) -> isize;
    }

    #[no_mangle]
    pub unsafe extern "C" fn readv(fd: c_int, iov: *const c_void, iovcnt: c_int) -> isize {
        if iovcnt < 0 {
            unsafe { set_errno(EINVAL) };
            return -1;
        }
        let r = unsafe { sys_readv(fd, iov, iovcnt as usize) };
        if r < 0 {
            unsafe { set_errno((-r) as c_int) };
            -1
        } else {
            r
        }
    }

    #[no_mangle]
    pub unsafe extern "C" fn writev(fd: c_int, iov: *const c_void, iovcnt: c_int) -> isize {
        if iovcnt < 0 {
            unsafe { set_errno(EINVAL) };
            return -1;
        }
        let r = unsafe { sys_writev(fd, iov, iovcnt as usize) };
        if r < 0 {
            unsafe { set_errno((-r) as c_int) };
            -1
        } else {
            r
        }
    }

    // ---- Signals (no-ops: SexOS programs have no Unix signals) ----------------------------

    #[repr(C)]
    pub struct kernel_sigaction {
        bytes: [u8; 152],
    }

    #[no_mangle]
    pub unsafe extern "C" fn sigaction(
        _sig: c_int,
        _act: *const kernel_sigaction,
        oldact: *mut kernel_sigaction,
    ) -> c_int {
        if !oldact.is_null() {
            unsafe { core::ptr::write_bytes(oldact.cast::<u8>(), 0, 152) };
        }
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn sigemptyset(set: *mut u8) -> c_int {
        if !set.is_null() {
            unsafe { core::ptr::write_bytes(set, 0, 128) };
        }
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn sigfillset(set: *mut u8) -> c_int {
        if !set.is_null() {
            unsafe { core::ptr::write_bytes(set, 0xff, 128) };
        }
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn sigaddset(_set: *mut u8, _sig: c_int) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn sigdelset(_set: *mut u8, _sig: c_int) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn sigismember(_set: *const u8, _sig: c_int) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn sigprocmask(_how: c_int, _set: *const u8, oldset: *mut u8) -> c_int {
        if !oldset.is_null() {
            unsafe { core::ptr::write_bytes(oldset, 0, 128) };
        }
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn pthread_sigmask(how: c_int, set: *const u8, oldset: *mut u8) -> c_int {
        unsafe { sigprocmask(how, set, oldset) }
    }

    #[repr(C)]
    pub struct stack_t {
        ss_sp: *mut c_void,
        ss_flags: c_int,
        _pad: c_int,
        ss_size: usize,
    }

    #[no_mangle]
    pub unsafe extern "C" fn sigaltstack(_ss: *const stack_t, old_ss: *mut stack_t) -> c_int {
        if !old_ss.is_null() {
            unsafe {
                *old_ss = stack_t {
                    ss_sp: core::ptr::null_mut(),
                    ss_flags: 2, // SS_DISABLE
                    _pad: 0,
                    ss_size: 0,
                };
            }
        }
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn killpg(_pgrp: c_int, _sig: c_int) -> c_int {
        unsafe { set_errno(ESRCH) };
        -1
    }

    #[no_mangle]
    pub extern "C" fn alarm(_seconds: c_uint) -> c_uint {
        0
    }

    // ---- Resource limits, usage, wait4, process metadata ---------------------------------

    #[repr(C)]
    pub struct rlimit {
        rlim_cur: u64,
        rlim_max: u64,
    }

    #[no_mangle]
    pub unsafe extern "C" fn getrlimit(resource: c_int, rlim: *mut rlimit) -> c_int {
        if rlim.is_null() {
            unsafe { set_errno(EINVAL) };
            return -1;
        }
        // musl x86_64: RLIMIT_STACK = 3, RLIMIT_CORE = 4, RLIMIT_NOFILE = 7.
        let (cur, max) = match resource {
            3 => (16 * 1024 * 1024, 16 * 1024 * 1024),
            4 => (0, 0),
            7 => (1024, 1024),
            _ => (u64::MAX, u64::MAX),
        };
        unsafe {
            (*rlim).rlim_cur = cur;
            (*rlim).rlim_max = max;
        }
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn setrlimit(_resource: c_int, _rlim: *const rlimit) -> c_int {
        0
    }

    #[repr(C)]
    pub struct rusage {
        ru_utime: [i64; 2],
        ru_stime: [i64; 2],
        rest: [i64; 14],
    }

    #[no_mangle]
    pub unsafe extern "C" fn getrusage(_who: c_int, usage: *mut rusage) -> c_int {
        if usage.is_null() {
            unsafe { set_errno(EINVAL) };
            return -1;
        }
        let mut ts = sex_libc::time::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        unsafe { sex_libc::time::clock_gettime(1, &mut ts) };
        unsafe {
            *usage = rusage {
                ru_utime: [ts.tv_sec, ts.tv_nsec / 1000],
                ru_stime: [0, 0],
                rest: [0; 14],
            };
        }
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn wait4(
        pid: c_int,
        status: *mut c_int,
        options: c_int,
        usage: *mut rusage,
    ) -> c_int {
        if !usage.is_null() {
            unsafe {
                core::ptr::write_bytes(usage.cast::<u8>(), 0, core::mem::size_of::<rusage>())
            };
        }
        unsafe { sex_libc::posix_process::waitpid(pid, status, options) }
    }

    #[no_mangle]
    pub extern "C" fn getpagesize() -> c_int {
        4096
    }

    #[no_mangle]
    pub extern "C" fn getuid() -> c_uint {
        0
    }
    #[no_mangle]
    pub extern "C" fn geteuid() -> c_uint {
        0
    }
    #[no_mangle]
    pub extern "C" fn getgid() -> c_uint {
        0
    }
    #[no_mangle]
    pub extern "C" fn getegid() -> c_uint {
        0
    }
    #[no_mangle]
    pub extern "C" fn getppid() -> c_int {
        1
    }
    #[no_mangle]
    pub extern "C" fn getpgrp() -> c_int {
        1
    }
    #[no_mangle]
    pub extern "C" fn umask(_mask: c_uint) -> c_uint {
        0o022
    }

    #[repr(C)]
    pub struct utsname {
        fields: [[u8; 65]; 6],
    }

    #[no_mangle]
    pub unsafe extern "C" fn uname(buf: *mut utsname) -> c_int {
        if buf.is_null() {
            unsafe { set_errno(EINVAL) };
            return -1;
        }
        let mut out = utsname {
            fields: [[0; 65]; 6],
        };
        for (slot, val) in [
            (0, &b"SexOS"[..]),
            (1, &b"sexos"[..]),
            (2, &b"1.0"[..]),
            (3, &b"1.0"[..]),
            (4, &b"x86_64"[..]),
            (5, &b"local"[..]),
        ] {
            out.fields[slot][..val.len()].copy_from_slice(val);
        }
        unsafe { *buf = out };
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn getpwuid(_uid: c_uint) -> *mut c_void {
        core::ptr::null_mut()
    }

    #[no_mangle]
    pub unsafe extern "C" fn getpwuid_r(
        _uid: c_uint,
        _pwd: *mut c_void,
        _buf: *mut c_char,
        _buflen: usize,
        result: *mut *mut c_void,
    ) -> c_int {
        if !result.is_null() {
            unsafe { *result = core::ptr::null_mut() };
        }
        ENOENT
    }

    #[no_mangle]
    pub unsafe extern "C" fn getpwnam(_name: *const c_char) -> *mut c_void {
        core::ptr::null_mut()
    }

    #[no_mangle]
    pub unsafe extern "C" fn getpwnam_r(
        _name: *const c_char,
        _pwd: *mut c_void,
        _buf: *mut c_char,
        _buflen: usize,
        result: *mut *mut c_void,
    ) -> c_int {
        if !result.is_null() {
            unsafe { *result = core::ptr::null_mut() };
        }
        ENOENT
    }

    // ---- Filesystem & path helpers within the program's own folder -----------------------

    #[no_mangle]
    pub unsafe extern "C" fn realpath(
        path: *const c_char,
        resolved_path: *mut c_char,
    ) -> *mut c_char {
        if path.is_null() {
            unsafe { set_errno(EINVAL) };
            return core::ptr::null_mut();
        }
        let raw = unsafe { CStr::from_ptr(path) }.to_bytes();
        if raw.is_empty() {
            unsafe { set_errno(ENOENT) };
            return core::ptr::null_mut();
        }
        let mut st: sex_libc::posix::stat = unsafe { core::mem::zeroed() };
        if unsafe { sex_libc::posix::stat(path, &mut st) } != 0 {
            return core::ptr::null_mut();
        }
        let resolved = match sex_std::path::resolve(raw) {
            Ok(rel) if rel.is_empty() => b"/".to_vec(),
            Ok(rel) if rel.starts_with(b"@") => rel,
            Ok(rel) => {
                let mut v = Vec::with_capacity(rel.len() + 1);
                v.push(b'/');
                v.extend_from_slice(&rel);
                v
            }
            Err(_) => {
                unsafe { set_errno(EINVAL) };
                return core::ptr::null_mut();
            }
        };
        if resolved.len() + 1 > PATH_MAX {
            unsafe { set_errno(ERANGE) };
            return core::ptr::null_mut();
        }
        let out = if resolved_path.is_null() {
            unsafe { sex_libc::mem::malloc(resolved.len() + 1).cast::<c_char>() }
        } else {
            resolved_path
        };
        if out.is_null() {
            return core::ptr::null_mut();
        }
        unsafe {
            core::ptr::copy_nonoverlapping(resolved.as_ptr().cast::<c_char>(), out, resolved.len());
            *out.add(resolved.len()) = 0;
        }
        out
    }

    #[no_mangle]
    pub unsafe extern "C" fn readlink(
        _path: *const c_char,
        _buf: *mut c_char,
        _bufsiz: usize,
    ) -> isize {
        unsafe { set_errno(EINVAL) };
        -1
    }

    #[no_mangle]
    pub unsafe extern "C" fn symlink(_target: *const c_char, _linkpath: *const c_char) -> c_int {
        unsafe { set_errno(ENOSYS) };
        -1
    }

    #[no_mangle]
    pub unsafe extern "C" fn link(_oldpath: *const c_char, _newpath: *const c_char) -> c_int {
        unsafe { set_errno(ENOSYS) };
        -1
    }

    #[no_mangle]
    pub unsafe extern "C" fn chmod(_path: *const c_char, _mode: c_uint) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn fchmod(_fd: c_int, _mode: c_uint) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn chown(_path: *const c_char, _owner: c_uint, _group: c_uint) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn fchown(_fd: c_int, _owner: c_uint, _group: c_uint) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn utimes(_filename: *const c_char, _times: *const c_void) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn futimens(_fd: c_int, _times: *const c_void) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn utimensat(
        _dirfd: c_int,
        _pathname: *const c_char,
        _times: *const c_void,
        _flags: c_int,
    ) -> c_int {
        0
    }

    #[repr(C)]
    pub struct statvfs {
        f_bsize: c_ulong,
        f_frsize: c_ulong,
        f_blocks: u64,
        f_bfree: u64,
        f_bavail: u64,
        f_files: u64,
        f_ffree: u64,
        f_favail: u64,
        f_fsid: c_ulong,
        __f_unused: c_int,
        f_flag: c_ulong,
        f_namemax: c_ulong,
        __f_spare: [c_int; 6],
    }

    fn fill_statvfs(out: *mut statvfs) -> c_int {
        if out.is_null() {
            unsafe { set_errno(EINVAL) };
            return -1;
        }
        unsafe {
            *out = statvfs {
                f_bsize: 4096,
                f_frsize: 4096,
                f_blocks: 262_144,
                f_bfree: 196_608,
                f_bavail: 196_608,
                f_files: 65_536,
                f_ffree: 60_000,
                f_favail: 60_000,
                f_fsid: 1,
                __f_unused: 0,
                f_flag: 0,
                f_namemax: 255,
                __f_spare: [0; 6],
            };
        }
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn statvfs(_path: *const c_char, buf: *mut statvfs) -> c_int {
        fill_statvfs(buf)
    }

    #[no_mangle]
    pub unsafe extern "C" fn fstatvfs(_fd: c_int, buf: *mut statvfs) -> c_int {
        fill_statvfs(buf)
    }

    #[no_mangle]
    pub unsafe extern "C" fn posix_fallocate(fd: c_int, offset: i64, len: i64) -> c_int {
        if offset < 0 || len <= 0 {
            return EINVAL;
        }
        let end = offset.saturating_add(len);
        let mut st: sex_libc::posix::stat = unsafe { core::mem::zeroed() };
        if unsafe { sex_libc::posix::fstat(fd, &mut st) } != 0 {
            return unsafe { *sex_libc::__errno_location() };
        }
        if st.st_size < end && unsafe { sex_libc::posix::ftruncate(fd, end) } != 0 {
            return unsafe { *sex_libc::__errno_location() };
        }
        0
    }

    #[no_mangle]
    pub extern "C" fn flock(_fd: c_int, _operation: c_int) -> c_int {
        0
    }

    #[no_mangle]
    pub extern "C" fn lockf(_fd: c_int, _cmd: c_int, _len: i64) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn pipe(_pipefd: *mut c_int) -> c_int {
        unsafe { set_errno(ENOSYS) };
        -1
    }

    #[no_mangle]
    pub unsafe extern "C" fn pipe2(_pipefd: *mut c_int, _flags: c_int) -> c_int {
        unsafe { set_errno(ENOSYS) };
        -1
    }

    // ---- String / error / dlopen / C++ thread-exit shims ---------------------------------

    #[no_mangle]
    pub unsafe extern "C" fn strerror_r(errnum: c_int, buf: *mut c_char, buflen: usize) -> c_int {
        if buf.is_null() || buflen == 0 {
            return ERANGE;
        }
        let msg = unsafe { sex_libc::string::strerror(errnum) };
        let bytes = if msg.is_null() {
            &b"Unknown error"[..]
        } else {
            unsafe { CStr::from_ptr(msg) }.to_bytes()
        };
        if bytes.len() + 1 > buflen {
            let copy_len = buflen - 1;
            unsafe {
                core::ptr::copy_nonoverlapping(bytes.as_ptr().cast::<c_char>(), buf, copy_len);
                *buf.add(copy_len) = 0;
            }
            return ERANGE;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr().cast::<c_char>(), buf, bytes.len());
            *buf.add(bytes.len()) = 0;
        }
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn __xpg_strerror_r(
        errnum: c_int,
        buf: *mut c_char,
        buflen: usize,
    ) -> c_int {
        unsafe { strerror_r(errnum, buf, buflen) }
    }

    #[no_mangle]
    pub unsafe extern "C" fn dlopen(_filename: *const c_char, _flags: c_int) -> *mut c_void {
        core::ptr::null_mut()
    }

    #[no_mangle]
    pub unsafe extern "C" fn dlsym(_handle: *mut c_void, _symbol: *const c_char) -> *mut c_void {
        core::ptr::null_mut()
    }

    #[no_mangle]
    pub unsafe extern "C" fn dlclose(_handle: *mut c_void) -> c_int {
        0
    }

    #[no_mangle]
    pub extern "C" fn dlerror() -> *mut c_char {
        b"dynamic loading disabled on SexOS\0".as_ptr() as *mut c_char
    }

    #[no_mangle]
    pub unsafe extern "C" fn dladdr(_addr: *const c_void, _info: *mut c_void) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn __cxa_thread_atexit(
        _dtor: unsafe extern "C" fn(*mut c_void),
        _obj: *mut c_void,
        _dso_symbol: *mut c_void,
    ) -> c_int {
        0
    }

    #[no_mangle]
    pub unsafe extern "C" fn __cxa_thread_atexit_impl(
        _dtor: unsafe extern "C" fn(*mut c_void),
        _obj: *mut c_void,
        _dso_symbol: *mut c_void,
    ) -> c_int {
        0
    }

    #[inline(never)]
    pub fn touch_all() -> usize {
        (readv as *const () as usize)
            ^ (writev as *const () as usize)
            ^ (sigaction as *const () as usize)
            ^ (sigemptyset as *const () as usize)
            ^ (sigfillset as *const () as usize)
            ^ (sigaddset as *const () as usize)
            ^ (sigdelset as *const () as usize)
            ^ (sigismember as *const () as usize)
            ^ (sigprocmask as *const () as usize)
            ^ (pthread_sigmask as *const () as usize)
            ^ (sigaltstack as *const () as usize)
            ^ (killpg as *const () as usize)
            ^ (alarm as *const () as usize)
            ^ (getrlimit as *const () as usize)
            ^ (setrlimit as *const () as usize)
            ^ (getrusage as *const () as usize)
            ^ (wait4 as *const () as usize)
            ^ (getpagesize as *const () as usize)
            ^ (getuid as *const () as usize)
            ^ (geteuid as *const () as usize)
            ^ (getgid as *const () as usize)
            ^ (getegid as *const () as usize)
            ^ (getppid as *const () as usize)
            ^ (getpgrp as *const () as usize)
            ^ (umask as *const () as usize)
            ^ (uname as *const () as usize)
            ^ (getpwuid as *const () as usize)
            ^ (getpwuid_r as *const () as usize)
            ^ (getpwnam as *const () as usize)
            ^ (getpwnam_r as *const () as usize)
            ^ (realpath as *const () as usize)
            ^ (readlink as *const () as usize)
            ^ (symlink as *const () as usize)
            ^ (link as *const () as usize)
            ^ (chmod as *const () as usize)
            ^ (fchmod as *const () as usize)
            ^ (chown as *const () as usize)
            ^ (fchown as *const () as usize)
            ^ (utimes as *const () as usize)
            ^ (futimens as *const () as usize)
            ^ (utimensat as *const () as usize)
            ^ (statvfs as *const () as usize)
            ^ (fstatvfs as *const () as usize)
            ^ (posix_fallocate as *const () as usize)
            ^ (flock as *const () as usize)
            ^ (lockf as *const () as usize)
            ^ (pipe as *const () as usize)
            ^ (pipe2 as *const () as usize)
            ^ (strerror_r as *const () as usize)
            ^ (__xpg_strerror_r as *const () as usize)
            ^ (dlopen as *const () as usize)
            ^ (dlsym as *const () as usize)
            ^ (dlclose as *const () as usize)
            ^ (dlerror as *const () as usize)
            ^ (dladdr as *const () as usize)
            ^ (__cxa_thread_atexit as *const () as usize)
            ^ (__cxa_thread_atexit_impl as *const () as usize)
    }
}
