// SPDX-License-Identifier: GPL-3.0-only
//! Builds the C++ program in cxx/ with CMake through sdk/cmake/sexos-toolchain.cmake
//! (an ordinary CMakeLists.txt: nothing SexOS-specific in it), renames its `main` to
//! `sex_c_main` so this crate's launcher can start it on sex-libc, and links libc++
//! (exceptions, RTTI, libunwind folded into libc++abi). Without libc++ or CMake (or
//! on the host) the program still builds and says so: `cfg(cxx_program)` marks a
//! build that has the C++ part.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rustc-link-arg-bins=-zstack-size=8388608");
    println!("cargo:rerun-if-changed=cxx");
    println!("cargo:rerun-if-changed=../../sdk/cmake/sexos-toolchain.cmake");
    println!("cargo:rerun-if-env-changed=SEXOS_LIBCXX");
    println!("cargo::rustc-check-cfg=cfg(cxx_program)");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("hermit") { return; }
    let dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = dir.join("../..");
    let cxx = env::var("SEXOS_LIBCXX").map(PathBuf::from).unwrap_or_else(|_| root.join("target/libcxx"));
    println!("cargo:rerun-if-changed={}", cxx.join("lib/libc++abi.a").display());
    if !cxx.join("lib/libc++.a").exists() {
        println!("cargo:warning=libc++ not built (looked in {}): run scripts/build_libcxx.sh", cxx.display());
        return;
    }
    if Command::new("cmake").arg("--version").output().is_err() {
        println!("cargo:warning=cmake not found: the C++ part is left out");
        return;
    }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let build = out.join("cmake");
    let toolchain = root.join("sdk/cmake/sexos-toolchain.cmake");
    let mut configure = Command::new("cmake");
    configure.arg("-S").arg(dir.join("cxx")).arg("-B").arg(&build)
        .arg(format!("-DCMAKE_TOOLCHAIN_FILE={}", toolchain.display()))
        .arg(format!("-DSEXOS_LIBCXX={}", cxx.display()))
        .arg("-DCMAKE_BUILD_TYPE=Release");
    if Command::new("ninja").arg("--version").output().is_ok() { configure.args(["-G", "Ninja"]); }
    assert!(configure.status().expect("cmake").success(), "configuring cxx/ with the SexOS toolchain failed");
    assert!(Command::new("cmake").arg("--build").arg(&build).status().unwrap().success(), "building cxx/ failed");
    // The launcher (src/main.rs) is a Rust std program and has its own `main`.
    let lib = out.join("libcxxhello.a");
    let status = Command::new("llvm-objcopy").arg("--redefine-sym=main=sex_c_main")
        .arg(build.join("libcxxhello.a")).arg(&lib).status().expect("llvm-objcopy");
    assert!(status.success(), "renaming main failed");
    println!("cargo:rustc-cfg=cxx_program");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-search=native={}", cxx.join("lib").display());
    // libc++ asks for -lpthread and -lc by pragma; sex-libc provides both.
    println!("cargo:rustc-link-arg=--no-dependent-libraries");
    for l in ["cxxhello", "c++", "c++abi"] {
        println!("cargo:rustc-link-lib=static={l}");
    }
}
