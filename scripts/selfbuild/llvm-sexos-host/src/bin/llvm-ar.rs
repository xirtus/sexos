// SPDX-License-Identifier: GPL-3.0-only
//! `llvm-ar` (static archive packer & symbol-table indexer, also `llvm-ranlib` via `s`)
//! on SexOS `x86_64-sex-std.json`.
use core::ffi::{c_char, c_int};
use llvm_sexos_host as _;

#[cfg(has_llvm_ar)]
extern "C" {
    fn sexos_llvm_ar_entry(argc: c_int, argv: *mut *mut c_char) -> c_int;
}

fn main() {
    #[cfg(has_llvm_ar)]
    llvm_sexos_host::run_llvm_tool("/bin/llvm-ar", sexos_llvm_ar_entry);

    #[cfg(not(has_llvm_ar))]
    {
        eprintln!("llvm-ar was built without SEXOS_LLVM_BUILD_DIR; run scripts/selfbuild/build_llvm_sexos.sh");
        std::process::exit(1);
    }
}
