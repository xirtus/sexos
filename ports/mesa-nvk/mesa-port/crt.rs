// SPDX-License-Identifier: MIT
//! The SexOS std entry has already established TLS and the process environment.
//! LLD wraps its call to main so C constructors and libc exit hooks also run.
use core::ffi::{c_char, c_int};
use sex_std as _;

extern "C" {
    fn __real_main(argc: c_int, argv: *mut *mut c_char) -> c_int;
}

#[no_mangle]
pub unsafe extern "C" fn __wrap_main(argc: isize, argv: *const *const c_char) -> ! {
    // _start owns and leaks the null-terminated array. Give C a writable copy
    // of the pointers, just as a normal sex-libc program receives.
    let mut args: Vec<*mut c_char> = core::slice::from_raw_parts(argv, argc as usize)
        .iter().map(|&p| p.cast_mut()).collect();
    args.push(core::ptr::null_mut());
    sex_libc::posix::run(__real_main, &mut args)
}
