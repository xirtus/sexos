// SPDX-License-Identifier: GPL-3.0-only
//! The C library for C code that runs inside a SexOS program: FFmpeg first.
//!
//! SexOS is not POSIX and this is not a port of one. It is the small C surface a
//! portable C library such as FFmpeg actually calls, written in Rust on top of the
//! program's own heap (`alloc`) and nothing else. There are no files, processes,
//! signals or threads here: a C library gets its input and output from the Rust
//! program that links it, through callbacks (FFmpeg's `AVIOContext`), never by
//! reaching the system itself. So C code inside a program holds exactly the
//! authority of that program's BOOT row, like the program's Rust code. Threads
//! (`pthread`) are the program's own workers, so they add cores, not authority.
//!
//! Headers are musl's (MIT), installed by `scripts/build_ffmpeg.sh`; `long double`
//! is `double` there, because the soft-float target has no x87.
//!
//! Symbols are exported only for the SexOS target (`target_os = "none"`). Host
//! tests call the same functions as ordinary Rust, so they never replace the host's
//! own `malloc` or `printf`.
#![cfg_attr(not(test), no_std)]
#![feature(c_variadic)]
#![allow(clippy::missing_safety_doc)]
#![allow(non_camel_case_types)]

extern crate alloc;
use alloc::vec::Vec;

pub mod format;
pub mod mem;
pub mod stdio;
pub mod stdlib;
pub mod string;
pub mod math;
pub mod time;
pub mod pthread;
pub mod pthread_ext;
pub mod string_ext;
pub mod stdlib_ext;
pub mod math_ext;
pub mod misc_ext;
pub mod cxx;
pub mod locale;
pub mod wide;
pub mod posix_util;
pub mod setjmp;
#[cfg(target_os = "hermit")]
pub mod posix;
#[cfg(target_os = "hermit")]
pub mod posix_net;
#[cfg(target_os = "hermit")]
pub mod posix_process;
#[cfg(target_os = "hermit")]
pub mod posix_ext;

pub use core::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void};

/// `errno`: one per program; SexOS programs that use this library are single-threaded.
static mut ERRNO: c_int = 0;

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn __errno_location() -> *mut c_int {
    core::ptr::addr_of_mut!(ERRNO)
}

pub(crate) fn set_errno(value: c_int) {
    unsafe { *__errno_location() = value };
}

pub const EINVAL: c_int = 22;
pub const ENOENT: c_int = 2;
pub const ENOMEM: c_int = 12;
pub const ERANGE: c_int = 34;
pub const ENOSYS: c_int = 38;
pub const EBADF: c_int = 9;

/// Where the program sends C diagnostics (`fprintf(stderr, ...)`, FFmpeg's log).
/// A program sets it once at start, usually to its serial record.
static mut LOG: Option<fn(&[u8])> = None;

pub fn set_log(sink: fn(&[u8])) {
    unsafe { LOG = Some(sink) };
}

/// Sets the log only if the program set none: for a library that links C code.
pub fn set_log_default(sink: fn(&[u8])) {
    unsafe { if (*core::ptr::addr_of!(LOG)).is_none() { LOG = Some(sink) } };
}

pub(crate) fn log(bytes: &[u8]) {
    if let Some(sink) = unsafe { LOG } {
        sink(bytes);
    } else {
        // An ordinary program's diagnostics go to its standard error.
        #[cfg(target_os = "hermit")]
        posix::log_line(bytes);
    }
}

/// Ends the program. Set by the program, which knows how it ends itself.
static mut EXIT: Option<fn(c_int) -> !> = None;

pub fn set_exit(exit: fn(c_int) -> !) {
    unsafe { EXIT = Some(exit) };
}

/// Sets the exit only if the program set none.
pub fn set_exit_default(exit: fn(c_int) -> !) {
    unsafe { if (*core::ptr::addr_of!(EXIT)).is_none() { EXIT = Some(exit) } };
}

#[cfg_attr(target_os = "none", no_mangle)]
pub unsafe extern "C" fn abort() -> ! {
    log(b"abort() called");
    match unsafe { EXIT } {
        Some(exit) => exit(134),
        None => panic!("abort"),
    }
}

#[cfg_attr(target_os = "none", no_mangle)]
pub unsafe extern "C" fn exit(code: c_int) -> ! {
    cxx::run_at_exit();
    match unsafe { EXIT } {
        Some(exit) => exit(code),
        None => panic!("exit"),
    }
}

/// The environment: empty when a program starts (its settings come from its arguments
/// and its own folder). `setenv` and `unsetenv` change this program's own copy, which
/// `getenv` and `environ` read, as CPython's `os.environ` expects.
static mut ENV: Vec<Vec<u8>> = Vec::new();
static mut ENV_PTRS: Vec<*mut c_char> = Vec::new();
static mut EMPTY_ENV: [*mut c_char; 1] = [core::ptr::null_mut()];
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
#[allow(non_upper_case_globals)]
pub static mut environ: *mut *mut c_char = core::ptr::addr_of_mut!(EMPTY_ENV) as *mut *mut c_char;

/// The environment becomes `entries` (`KEY=VALUE` each ended by a NUL), as the program
/// that started this run handed it over (`posix::run`).
#[cfg(target_os = "hermit")]
pub(crate) unsafe fn env_seed(entries: &[u8]) {
    let env = unsafe { &mut *core::ptr::addr_of_mut!(ENV) };
    env.clear();
    for entry in entries.split(|b| *b == 0).filter(|e| e.len() > 1 && e[1..].contains(&b'=')) {
        let mut owned = entry.to_vec();
        owned.push(0);
        if !env.iter().any(|e| env_key(e) == env_key(&owned[..owned.len() - 1])) { env.push(owned); }
    }
    unsafe { env_rebuild() };
}

fn env_key(entry: &[u8]) -> &[u8] { &entry[..entry.iter().position(|&b| b == b'=').unwrap_or(entry.len())] }
unsafe fn env_rebuild() {
    unsafe {
        let env = &mut *core::ptr::addr_of_mut!(ENV);
        let ptrs = &mut *core::ptr::addr_of_mut!(ENV_PTRS);
        ptrs.clear();
        ptrs.extend(env.iter_mut().map(|e| e.as_mut_ptr().cast::<c_char>()));
        ptrs.push(core::ptr::null_mut());
        environ = ptrs.as_mut_ptr();
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn getenv(name: *const c_char) -> *mut c_char {
    if name.is_null() { return core::ptr::null_mut(); }
    let name = unsafe { stdio::c_str(name) };
    let env = unsafe { &mut *core::ptr::addr_of_mut!(ENV) };
    match env.iter_mut().find(|e| env_key(e) == name) {
        Some(e) => unsafe { e.as_mut_ptr().add(name.len() + 1).cast() },
        None => core::ptr::null_mut(),
    }
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn setenv(name: *const c_char, value: *const c_char, overwrite: c_int) -> c_int {
    let (name, value) = unsafe { (stdio::c_str(name), stdio::c_str(value)) };
    if name.is_empty() || name.contains(&b'=') { set_errno(EINVAL); return -1; }
    let env = unsafe { &mut *core::ptr::addr_of_mut!(ENV) };
    let mut entry = Vec::with_capacity(name.len() + value.len() + 2);
    entry.extend_from_slice(name);
    entry.push(b'=');
    entry.extend_from_slice(value);
    entry.push(0);
    match env.iter().position(|e| env_key(e) == name) {
        Some(_) if overwrite == 0 => return 0,
        Some(i) => env[i] = entry,
        None => env.push(entry),
    }
    unsafe { env_rebuild() };
    0
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn unsetenv(name: *const c_char) -> c_int {
    let name = unsafe { stdio::c_str(name) };
    if name.is_empty() || name.contains(&b'=') { set_errno(EINVAL); return -1; }
    unsafe {
        (*core::ptr::addr_of_mut!(ENV)).retain(|e| env_key(e) != name);
        env_rebuild();
    }
    0
}

/// `sysconf`: the page size, the clock tick of `times`, the cores this program's
/// threads use (musl's numbers); any other name is refused with EINVAL. dav1d asks
/// for the cores, CPython for the tick and the page size.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn sysconf(name: c_int) -> core::ffi::c_long {
    const SC_PAGESIZE: c_int = 30;
    const SC_NPROCESSORS_CONF: c_int = 83;
    const SC_NPROCESSORS_ONLN: c_int = 84;
    const SC_CLK_TCK: c_int = 2;
    match name {
        SC_PAGESIZE => 4096,
        SC_CLK_TCK => 100,
        SC_NPROCESSORS_CONF | SC_NPROCESSORS_ONLN => pthread::cores().max(1) as core::ffi::c_long,
        _ => { set_errno(EINVAL); -1 }
    }
}

/// Character set conversion is not offered; FFmpeg falls back to UTF-8 only.
#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn iconv_open(_to: *const c_char, _from: *const c_char) -> *mut c_void {
    set_errno(EINVAL);
    usize::MAX as *mut c_void
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn iconv(_cd: *mut c_void, _i: *mut *mut c_char, _il: *mut usize, _o: *mut *mut c_char, _ol: *mut usize) -> usize {
    set_errno(EINVAL);
    usize::MAX
}

#[cfg_attr(any(target_os = "none", target_os = "hermit"), no_mangle)]
pub unsafe extern "C" fn iconv_close(_cd: *mut c_void) -> c_int {
    0
}

/// No file system path reaches C code; see the crate notes.
#[cfg_attr(target_os = "none", no_mangle)]
pub unsafe extern "C" fn open(_path: *const c_char, _flags: c_int, _: ...) -> c_int {
    set_errno(ENOENT);
    -1
}
