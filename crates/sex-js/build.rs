// SPDX-License-Identifier: GPL-3.0-only
//! The native tier: translates quickjs.wasm to C with wasm2c (wabt) and compiles it with
//! clang, so SexOS runs QuickJS as machine code instead of interpreting it on wasmi.
//! Built for SexOS targets when wasm2c is on PATH (SEXJS_NATIVE=0 turns it off); on the
//! host only with SEXJS_NATIVE=1. `cfg(sexjs_native)` marks a build that has it.
use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo::rustc-check-cfg=cfg(sexjs_native)");
    println!("cargo:rerun-if-env-changed=SEXJS_NATIVE");
    for f in ["quickjs.wasm", "native/rt.c", "native/instance.h", "native/include"] { println!("cargo:rerun-if-changed={f}"); }
    let target = env::var("TARGET").unwrap_or_default();
    let sex = target.contains("sex");
    let want = env::var("SEXJS_NATIVE").ok();
    let arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let mac_arm = arch == "aarch64" && env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    if arch != "x86_64" && !mac_arm {
        if want.as_deref() == Some("1") { println!("cargo:warning=native QuickJS requires x86_64 or Apple Silicon; using wasmi on this host"); }
        return;
    }
    if want.as_deref() == Some("0") || (!sex && want.as_deref() != Some("1")) { return; }
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let c = out.join("qjs.c");
    match Command::new("wasm2c").args(["quickjs.wasm", "-n", "sexjs", "-o"]).arg(&c).status() {
        Ok(s) if s.success() => {}
        _ => {
            println!("cargo:warning=wasm2c (wabt) not found: JavaScript stays on the wasmi interpreter");
            return;
        }
    }
    let rt_h = String::from_utf8(Command::new("wasm2c").arg("--version").output().unwrap().stdout).unwrap();
    let rt_dir = ["/usr/include", "/usr/local/include", "/opt/homebrew/include", "/usr/src/wasm2c"].iter().map(PathBuf::from)
        .find(|d| d.join("wasm-rt.h").exists()).unwrap_or_else(|| panic!("wasm-rt.h for wasm2c {} not found", rt_h.trim()));
    // Copied beside qjs.c: its own directory (/usr/include) would bring the host libc.
    let header = std::fs::read_to_string(rt_dir.join("wasm-rt.h")).unwrap();
    let custom_pages = header.contains("uint32_t page_size");
    // Current wabt uses __thread even in C99. SexOS runs each engine on one
    // browser thread and does not initialize a C TLS block for this runtime.
    // Disable the storage qualifier explicitly in every conditional definition;
    // host tests retain wabt's normal thread-local trap state.
    let header = if sex {
        header.lines().map(|line| {
            if line.starts_with("#define WASM_RT_THREAD_LOCAL") { "#define WASM_RT_THREAD_LOCAL" }
            else { line }
        }).collect::<Vec<_>>().join("\n") + "\n"
    } else { header };
    std::fs::write(out.join("wasm-rt.h"), &header).unwrap();
    let resource = String::from_utf8(Command::new("clang").arg("-print-resource-dir").output().unwrap().stdout).unwrap();
    let mut objs = Vec::new();
    for (src, name) in [(c.clone(), "qjs.o"), (PathBuf::from("native/rt.c"), "rt.o")] {
        let obj = out.join(name);
        let mut cc = Command::new("clang");
        if mac_arm { cc.arg(format!("--target={target}")).arg("-DSEXJS_HOST_SETJMP=1"); }
        if mac_arm && src == c {
            cc.args(["-include", "native/instance.h", "-DSEXJS_CACHE_DEPTH=1"]);
        }
        if custom_pages { cc.arg("-DSEXJS_WASM_CUSTOM_PAGES=1"); }
        if sex {
            // C99: no thread-locals (a page's engine runs on one thread).
            cc.args(["-nostdinc", "--target=x86_64-unknown-none-elf", "-msse2", "-mno-avx", "-mno-red-zone", "-std=gnu99"]);
        } else {
            // C11: the trap state is thread-local, for tests that run engines side by side.
            cc.arg("-std=gnu11");
        }
        // SexOS sees only private headers and clang's. Host C11 wabt headers
        // may include threads.h/pthread.h, so retain the host system includes;
        // private headers remain first and the runtime still uses Rust allocation.
        cc.args(["-c", "-O2", "-fPIC", "-fno-stack-protector", "-ffunction-sections", "-fdata-sections", "-w"])
            .arg("-isystem").arg(format!("{}/include", resource.trim()))
            .arg("-Inative/include").arg("-I").arg(&out)
            // Explicit bounds checks keep scripts inside linear memory; deep JS recursion
            // stops at 4096 wasm calls (YouTube's search results nest deeper than 1024), which
            // fits the 8 MiB stack Kaleidoscope links in.
            .args(["-DWASM_RT_MEMCHECK_GUARD_PAGES=0", "-DWASM_RT_MEMCHECK_BOUNDS_CHECK=1", "-DWASM_RT_USE_MMAP=0", "-DWASM_RT_SKIP_SIGNAL_RECOVERY=1", "-DWASM_RT_MAX_CALL_STACK_DEPTH=4096"])
            .arg(&src).arg("-o").arg(&obj);
        assert!(cc.status().expect("clang").success(), "compiling {} failed", src.display());
        objs.push(obj);
    }
    let lib = out.join("libsexjs_native.a");
    let _ = std::fs::remove_file(&lib);
    assert!(Command::new("llvm-ar").arg("crs").arg(&lib).args(&objs).status().expect("llvm-ar").success());
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=sexjs_native");
    println!("cargo:rustc-cfg=sexjs_native");
}
