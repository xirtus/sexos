// SPDX-License-Identifier: GPL-2.0-or-later OR MIT
//! The C runtime of the SexOS sysroot (`libc.a`, built by scripts/build_sysroot.sh).
//!
//! A C or C++ program links this archive and is a finished SexOS program: the start
//! code (sex-std's `_start`, which sets up the thread-local block, the words the run
//! was started with and its environment), the C library (sex-libc: POSIX, stdio,
//! threads, sockets) and the Rust standard library both rest on.
//!
//! Rust std's start calls `main`. The sysroot links with `--wrap=main`, so that call
//! arrives here instead; this hands the program's own `main` (now `__real_main`) to
//! sex-libc, which seeds `environ`, runs the static constructors, calls it and
//! leaves through `exit` (atexit work, stream flushes).
#![no_std]
// On a host build (workspace checks) there is nothing to start: the archive is only
// meaningful for x86_64-sex-std.json.
#![cfg(target_os = "hermit")]
extern crate alloc;
use alloc::vec::Vec;
use core::ffi::{c_char, c_int};
use sex_std as _;

unsafe extern "C" {
    fn __real_main(argc: c_int, argv: *mut *mut c_char) -> c_int;
}

#[no_mangle]
pub unsafe extern "C" fn __wrap_main(argc: isize, argv: *const *const c_char) -> c_int {
    let mut words: Vec<*mut c_char> = (0..argc.max(0) as usize).map(|i| unsafe { *argv.add(i) } as *mut c_char).collect();
    words.push(core::ptr::null_mut());
    sex_libc::posix::run(__real_main, &mut words)
}
