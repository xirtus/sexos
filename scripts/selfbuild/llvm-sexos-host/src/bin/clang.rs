// SPDX-License-Identifier: GPL-3.0-only
//! `clang` (C11/C17, C++20 via `--driver-mode=g++`, and integrated x86_64 GAS assembler)
//! on SexOS `x86_64-sex-std.json`. Runs `-cc1` and `-cc1as` 100% in-process.
use core::ffi::{c_char, c_int};
use llvm_sexos_host as _;

#[cfg(has_clang)]
extern "C" {
    fn sexos_clang_entry(argc: c_int, argv: *mut *mut c_char, prepend_arg: *const c_char) -> c_int;
}

#[cfg(has_clang)]
unsafe extern "C" fn clang_trampoline(argc: c_int, argv: *mut *mut c_char) -> c_int {
    unsafe { sexos_clang_entry(argc, argv, core::ptr::null()) }
}

fn main() {
    #[cfg(has_clang)]
    llvm_sexos_host::run_llvm_tool("/bin/clang", clang_trampoline);

    #[cfg(not(has_clang))]
    {
        eprintln!("clang was built without SEXOS_LLVM_BUILD_DIR; run scripts/selfbuild/build_llvm_sexos.sh");
        std::process::exit(1);
    }
}
