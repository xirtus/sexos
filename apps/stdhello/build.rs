// SPDX-License-Identifier: GPL-3.0-only
//! An ordinary program's stack, as on Linux, and the shared object the dlopen checks load
//! (dl/dltest.c), built with clang and the toolchain's own linker and embedded in the
//! program. Without clang the program still builds and its dlopen check fails, saying so.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rustc-link-arg-bins=-zstack-size=8388608");
    // The loader refuses code holding WRPKRU/XRSTOR bytes; a displacement can hold them
    // by chance. scripts/sexos_build_trace.sh then relinks with SEX_LAYOUT_SEED, which
    // moves every section.
    println!("cargo:rerun-if-env-changed=SEX_LAYOUT_SEED");
    if let Some(seed) = env::var("SEX_LAYOUT_SEED").ok().filter(|s| !s.is_empty() && s != "0") {
        println!("cargo:rustc-link-arg-bins=--shuffle-sections=.rodata*={seed}");
        println!("cargo:rustc-link-arg-bins=--shuffle-sections=.text*={seed}");
    }
    println!("cargo:rerun-if-changed=dl/dltest.c");
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let library = out.join("libdltest.so");
    // Empty unless built below: the program then reports that no library was built.
    std::fs::write(&library, b"").unwrap();
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("hermit") { return; }
    let object = out.join("dltest.o");
    let compiled = Command::new("clang")
        .args(["--target=x86_64-unknown-none-elf", "-nostdinc", "-ffreestanding", "-std=c17", "-O2", "-fPIC", "-ftls-model=global-dynamic"])
        .args(["-msse2", "-mno-avx", "-mno-red-zone", "-fno-stack-protector", "-Wall", "-Werror", "-c", "dl/dltest.c", "-o"]).arg(&object)
        .status();
    if !compiled.as_ref().is_ok_and(|s| s.success()) {
        println!("cargo:warning=clang could not build dl/dltest.c ({compiled:?}): stdhello's dlopen check will fail");
        return;
    }
    // The toolchain's linker (the one programs link with), else the system's lld.
    let sysroot = String::from_utf8(Command::new(env::var("RUSTC").unwrap_or_else(|_| "rustc".into())).args(["--print", "sysroot"]).output().expect("rustc").stdout).unwrap();
    let rust_lld = PathBuf::from(sysroot.trim()).join("lib/rustlib").join(env::var("HOST").unwrap()).join("bin/rust-lld");
    let mut link = if rust_lld.exists() { let mut c = Command::new(rust_lld); c.args(["-flavor", "gnu"]); c } else { Command::new("ld.lld") };
    let linked = link.args(["-shared", "--hash-style=gnu", "-z", "now", "-soname", "libdltest.so", "-o"]).arg(&library).arg(&object).status();
    assert!(linked.as_ref().is_ok_and(|s| s.success()), "linking libdltest.so failed: {linked:?}");
}
