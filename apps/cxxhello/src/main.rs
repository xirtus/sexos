// SPDX-License-Identifier: GPL-3.0-only
//! Starts the ordinary C++ program in cxx/: its `main(argc, argv)`, built by CMake
//! through sdk/cmake/sexos-toolchain.cmake, runs on libc++ (with exceptions, RTTI and
//! libunwind) over sex-libc and Rust std (sex-std), inside this program. This is the
//! pattern for any CMake-built C++ program: CMake makes a static library holding
//! `main`, build.rs renames it `sex_c_main`, and this launcher starts it.
use sex_std as _;
use sex_libc as _;

#[cfg(cxx_program)]
extern "C" {
    fn sex_c_main(argc: core::ffi::c_int, argv: *mut *mut core::ffi::c_char) -> core::ffi::c_int;
}

fn main() {
    #[cfg(cxx_program)]
    {
        let args: Vec<std::ffi::CString> = std::env::args().map(|a| std::ffi::CString::new(a).unwrap_or_default()).collect();
        let mut argv: Vec<*mut core::ffi::c_char> = args.iter().map(|a| a.as_ptr() as *mut _).collect();
        argv.push(core::ptr::null_mut());
        sex_libc::posix::run(sex_c_main, &mut argv);
    }
    #[cfg(not(cxx_program))]
    println!("This build has no C++ compiler output (libc++ or CMake was missing).");
}
