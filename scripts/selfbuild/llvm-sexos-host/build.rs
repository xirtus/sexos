// SPDX-License-Identifier: GPL-3.0-only
//! Links pre-built SexOS static LLVM/Clang archives and libc++ into `clang` and `llvm-ar`
//! binaries for `x86_64-sex-std.json`.
use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_clang)");
    println!("cargo::rustc-check-cfg=cfg(has_llvm_ar)");
    println!("cargo:rerun-if-changed=csrc/clang_entry.cpp");
    println!("cargo:rerun-if-changed=csrc/llvm_ar_entry.cpp");
    println!("cargo:rerun-if-changed=csrc/sexos_c_glue.c");
    for var in [
        "SEXOS_LLVM_BUILD_DIR",
        "SEXOS_LLVM_SRC_DIR",
        "SEXOS_LIBCXX_DIR",
        "MUSL_INCLUDE",
        "CLANG_CC",
        "CLANG_CXX",
        "LLVM_AR",
        "SEX_LAYOUT_SEED",
        "SEXOS_LLVM_SYMBOL_ORDER",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("hermit") {
        return;
    }

    // 16 MiB main stack satisfies Clang's DesiredStackSize (8 MiB) inline on the main thread.
    println!("cargo:rustc-link-arg-bins=-zstack-size=16777216");
    println!("cargo:rustc-link-arg-bins=--gc-sections");
    println!("cargo:rustc-link-arg-bins=--icf=all");
    println!("cargo:rustc-link-arg-bins=--no-dependent-libraries");

    if let Ok(order) = env::var("SEXOS_LLVM_SYMBOL_ORDER") {
        println!("cargo:rerun-if-changed={order}");
        println!("cargo:rustc-link-arg-bins=--symbol-ordering-file={order}");
        println!("cargo:rustc-link-arg-bins=--no-warn-symbol-ordering");
    }

    if let Some(seed) = env::var("SEX_LAYOUT_SEED")
        .ok()
        .filter(|s| !s.is_empty() && s != "0")
    {
        println!("cargo:rustc-link-arg-bins=--shuffle-sections=.rodata*={seed}");
        println!("cargo:rustc-link-arg-bins=--shuffle-sections=.text*={seed}");
    }

    let Some(llvm_build) = env::var("SEXOS_LLVM_BUILD_DIR").ok().map(PathBuf::from) else {
        println!("cargo:warning=SEXOS_LLVM_BUILD_DIR not set; building stub binaries");
        return;
    };
    let llvm_src = PathBuf::from(env::var("SEXOS_LLVM_SRC_DIR").expect("SEXOS_LLVM_SRC_DIR"));
    let libcxx = PathBuf::from(env::var("SEXOS_LIBCXX_DIR").expect("SEXOS_LIBCXX_DIR"));
    let musl = PathBuf::from(env::var("MUSL_INCLUDE").expect("MUSL_INCLUDE"));
    let cc = env::var("CLANG_CC").unwrap_or_else(|_| "clang".to_string());
    let cxx = env::var("CLANG_CXX").unwrap_or_else(|_| "clang++".to_string());
    let ar = env::var("LLVM_AR").unwrap_or_else(|_| "llvm-ar".to_string());

    let res = String::from_utf8(
        Command::new(&cc)
            .arg("-print-resource-dir")
            .output()
            .expect("clang -print-resource-dir")
            .stdout,
    )
    .unwrap();
    let res_inc = format!("{}/include", res.trim());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());

    let common_flags = [
        "--target=x86_64-unknown-none-elf",
        "-nostdinc",
        "-O2",
        "-fPIC",
        "-ffunction-sections",
        "-fdata-sections",
        "-msse2",
        "-mno-avx",
        "-mno-red-zone",
        "-fno-stack-protector",
        "-ftls-model=local-exec",
        "-D_GNU_SOURCE",
        "-D__unix__=1",
        "-D__sexos__=1",
    ];

    let c_glue_obj = out.join("sexos_c_glue.o");
    let st = Command::new(&cc)
        .args(common_flags)
        .arg("-isystem")
        .arg(&res_inc)
        .arg("-isystem")
        .arg(&musl)
        .args(["-c", "csrc/sexos_c_glue.c", "-o"])
        .arg(&c_glue_obj)
        .status()
        .expect("compile sexos_c_glue.c");
    assert!(st.success(), "sexos_c_glue.c compilation failed");

    let c_glue_lib = out.join("libsexos_c_glue.a");
    let _ = fs::remove_file(&c_glue_lib);
    assert!(Command::new(&ar)
        .arg("crs")
        .arg(&c_glue_lib)
        .arg(&c_glue_obj)
        .status()
        .unwrap()
        .success());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=sexos_c_glue");

    for (bin_name, rsp_name, entry_src, cfg_name) in [
        (
            "llvm-ar",
            "sexos-link-llvm-ar.rsp",
            "csrc/llvm_ar_entry.cpp",
            "has_llvm_ar",
        ),
        (
            "clang",
            "sexos-link-clang.rsp",
            "csrc/clang_entry.cpp",
            "has_clang",
        ),
    ] {
        let rsp_path = llvm_build.join(rsp_name);
        println!("cargo:rerun-if-changed={}", rsp_path.display());
        if !rsp_path.exists() {
            continue;
        }
        println!("cargo:rustc-cfg={cfg_name}");
        let entry_obj = out.join(format!("{bin_name}_entry.o"));
        let st = Command::new(&cxx)
            .args(common_flags)
            .args([
                "-nostdinc++",
                "-std=c++17",
                "-fno-exceptions",
                "-fno-rtti",
                "-fno-c++-static-destructors",
                "-fno-use-cxa-atexit",
            ])
            .arg("-isystem")
            .arg(libcxx.join("include/c++/v1"))
            .arg("-isystem")
            .arg(&res_inc)
            .arg("-isystem")
            .arg(&musl)
            .arg("-I")
            .arg(llvm_build.join("include"))
            .arg("-I")
            .arg(llvm_src.join("llvm/include"))
            .arg("-c")
            .arg(entry_src)
            .arg("-o")
            .arg(&entry_obj)
            .status()
            .expect("compile entry.cpp");
        assert!(st.success(), "{entry_src} compilation failed");

        println!(
            "cargo:rustc-link-arg-bin={bin_name}={}",
            entry_obj.display()
        );
        println!("cargo:rustc-link-arg-bin={bin_name}=--start-group");
        let rsp = fs::read_to_string(&rsp_path).expect("read link rsp");
        for line in rsp.lines().map(str::trim).filter(|l| !l.is_empty()) {
            println!("cargo:rustc-link-arg-bin={bin_name}={line}");
        }
        println!(
            "cargo:rustc-link-arg-bin={bin_name}={}",
            libcxx.join("lib/libc++.a").display()
        );
        println!(
            "cargo:rustc-link-arg-bin={bin_name}={}",
            libcxx.join("lib/libc++abi.a").display()
        );
        println!("cargo:rustc-link-arg-bin={bin_name}=--end-group");
    }
}
