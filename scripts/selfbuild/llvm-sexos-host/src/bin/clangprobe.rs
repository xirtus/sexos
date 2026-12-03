// SPDX-License-Identifier: GPL-3.0-only
//! End-to-end SexOS build probe for `clang` and `llvm-ar` on `x86_64-sex-std.json`.
//!
//! Creates a capability-granted working subfolder (`work/`), writes C11 (`test.c`),
//! C-preprocessed x86_64 GAS assembly (`asm.S`), and C++20 (`plus.cpp`) inputs, invokes
//! `clang` and `llvm-ar` via `std::process::Command::current_dir("work")`, and verifies
//! the resulting ELF64 relocatable objects and GNU/BSD static archive symbol index.
use sex_std as _;
use std::fs;
use std::process::Command;

const C11_SRC: &str = r#"
_Static_assert(sizeof(long) == 8, "LP64 expected");

struct Pair {
    int a;
    int b;
};

int sexos_c_compute(int x) {
    struct Pair p = { .a = x * 3, .b = 7 };
    int acc = p.a + p.b;
    for (int i = 0; i < 4; ++i) {
        acc ^= (i + 1);
    }
    return acc;
}
"#;

const GAS_ASM_SRC: &str = r#"
#define MAGIC_ADDEND 42

.text
.globl sexos_asm_mix
.type sexos_asm_mix, @function
sexos_asm_mix:
    leal MAGIC_ADDEND(%rdi, %rdi, 2), %eax
    retq
.size sexos_asm_mix, .-sexos_asm_mix
"#;

const CXX20_SRC: &str = r#"
namespace {
struct Scaler {
    int factor;
    constexpr int apply(int v) const noexcept { return v * factor + 5; }
};
}

extern "C" int sexos_cxx_scale(int x) {
    constexpr Scaler s{11};
    return s.apply(x);
}
"#;

fn check_elf64_rel_symbol(bytes: &[u8], symbol: &[u8]) -> Result<usize, String> {
    if bytes.len() < 64 || &bytes[..4] != b"\x7fELF" {
        return Err("missing ELF magic".into());
    }
    if bytes[4] != 2 || bytes[5] != 1 {
        return Err(format!(
            "unexpected EI_CLASS={} EI_DATA={}",
            bytes[4], bytes[5]
        ));
    }
    let e_type = u16::from_le_bytes([bytes[16], bytes[17]]);
    let e_machine = u16::from_le_bytes([bytes[18], bytes[19]]);
    if e_type != 1 || e_machine != 62 {
        return Err(format!(
            "expected ET_REL(1)/EM_X86_64(62), got type={e_type} machine={e_machine}"
        ));
    }
    if !bytes.windows(symbol.len()).any(|w| w == symbol) {
        return Err(format!(
            "symbol {:?} not found in object",
            String::from_utf8_lossy(symbol)
        ));
    }
    Ok(bytes.len())
}

fn main() {
    println!("LLVM & Clang self-hosting probe on SexOS");
    let (mut passed, mut total) = (0usize, 0usize);
    let mut record_check = |name: &str, ok: bool, detail: String| {
        total += 1;
        if ok {
            passed += 1;
        }
        let status = if ok { "ok" } else { "FAIL" };
        println!("{status:4} {name}: {detail}");
        sex_std::record(&format!("[clangprobe.check] {status} {name}: {detail}"));
    };

    let _ = fs::remove_dir_all("work");
    if let Err(e) = fs::create_dir_all("work") {
        record_check("setup-work-dir", false, format!("{e:?}"));
        sex_std::record(&format!("[clangprobe.fail] passed={passed}/{total}"));
        std::process::exit(1);
    }
    fs::write("work/test.c", C11_SRC).expect("write test.c");
    fs::write("work/asm.S", GAS_ASM_SRC).expect("write asm.S");
    fs::write("work/plus.cpp", CXX20_SRC).expect("write plus.cpp");

    // 1. clang --version
    let ver = Command::new("clang").arg("--version").output();
    match ver {
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stdout);
            let first = text.lines().next().unwrap_or("").to_string();
            let ok = o.status.success() && text.contains("clang version 22.1.8");
            record_check("clang-version", ok, first);
        }
        Err(e) => record_check("clang-version", false, format!("{e:?}")),
    }

    // 2. clang -std=c11 -O2 -c test.c -o test.o
    let c_res = Command::new("clang")
        .args([
            "-std=c11",
            "-O2",
            "-mno-red-zone",
            "-fno-stack-protector",
            "-c",
            "test.c",
            "-o",
            "test.o",
        ])
        .current_dir("work")
        .output();
    match c_res {
        Ok(o) if o.status.success() => match fs::read("work/test.o")
            .map_err(|e| e.to_string())
            .and_then(|b| check_elf64_rel_symbol(&b, b"sexos_c_compute"))
        {
            Ok(sz) => record_check(
                "clang-c11-obj",
                true,
                format!("test.o ({sz} bytes, EM_X86_64 ET_REL)"),
            ),
            Err(err) => record_check("clang-c11-obj", false, err),
        },
        Ok(o) => record_check(
            "clang-c11-obj",
            false,
            format!(
                "status={:?} stderr={}",
                o.status.code(),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
        ),
        Err(e) => record_check("clang-c11-obj", false, format!("{e:?}")),
    }

    // 3. clang -c asm.S -o asm.o (C preprocessor -cc1 -E + integrated GAS -cc1as in-process)
    let asm_res = Command::new("clang")
        .args(["-c", "asm.S", "-o", "asm.o"])
        .current_dir("work")
        .output();
    match asm_res {
        Ok(o) if o.status.success() => match fs::read("work/asm.o")
            .map_err(|e| e.to_string())
            .and_then(|b| check_elf64_rel_symbol(&b, b"sexos_asm_mix"))
        {
            Ok(sz) => record_check(
                "clang-gas-asm-obj",
                true,
                format!("asm.o ({sz} bytes, EM_X86_64 ET_REL)"),
            ),
            Err(err) => record_check("clang-gas-asm-obj", false, err),
        },
        Ok(o) => record_check(
            "clang-gas-asm-obj",
            false,
            format!(
                "status={:?} stderr={}",
                o.status.code(),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
        ),
        Err(e) => record_check("clang-gas-asm-obj", false, format!("{e:?}")),
    }

    // 4. clang --driver-mode=g++ -std=c++20 -fno-exceptions -fno-rtti -O2 -c plus.cpp -o plus.o
    let cxx_res = Command::new("clang")
        .args([
            "--driver-mode=g++",
            "-std=c++20",
            "-fno-exceptions",
            "-fno-rtti",
            "-O2",
            "-mno-red-zone",
            "-fno-stack-protector",
            "-c",
            "plus.cpp",
            "-o",
            "plus.o",
        ])
        .current_dir("work")
        .output();
    match cxx_res {
        Ok(o) if o.status.success() => match fs::read("work/plus.o")
            .map_err(|e| e.to_string())
            .and_then(|b| check_elf64_rel_symbol(&b, b"sexos_cxx_scale"))
        {
            Ok(sz) => record_check(
                "clang-cxx20-obj",
                true,
                format!("plus.o ({sz} bytes, EM_X86_64 ET_REL)"),
            ),
            Err(err) => record_check("clang-cxx20-obj", false, err),
        },
        Ok(o) => record_check(
            "clang-cxx20-obj",
            false,
            format!(
                "status={:?} stderr={}",
                o.status.code(),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
        ),
        Err(e) => record_check("clang-cxx20-obj", false, format!("{e:?}")),
    }

    // 5. llvm-ar crs libtest.a test.o asm.o plus.o
    let ar_res = Command::new("llvm-ar")
        .args(["crs", "libtest.a", "test.o", "asm.o", "plus.o"])
        .current_dir("work")
        .output();
    match ar_res {
        Ok(o) if o.status.success() => match fs::read("work/libtest.a") {
            Ok(ar_bytes) => {
                let has_magic = ar_bytes.starts_with(b"!<arch>\n");
                let has_syms = [
                    &b"sexos_c_compute"[..],
                    &b"sexos_asm_mix"[..],
                    &b"sexos_cxx_scale"[..],
                ]
                .iter()
                .all(|sym| ar_bytes.windows(sym.len()).any(|w| w == *sym));
                record_check(
                    "llvm-ar-pack",
                    has_magic && has_syms,
                    format!(
                        "libtest.a ({} bytes, !<arch>={has_magic}, syms={has_syms})",
                        ar_bytes.len()
                    ),
                );
            }
            Err(e) => record_check("llvm-ar-pack", false, format!("{e:?}")),
        },
        Ok(o) => record_check(
            "llvm-ar-pack",
            false,
            format!(
                "status={:?} stderr={}",
                o.status.code(),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
        ),
        Err(e) => record_check("llvm-ar-pack", false, format!("{e:?}")),
    }

    // 6. llvm-ar t libtest.a
    let ar_list = Command::new("llvm-ar")
        .args(["t", "libtest.a"])
        .current_dir("work")
        .output();
    match ar_list {
        Ok(o) if o.status.success() => {
            let listing = String::from_utf8_lossy(&o.stdout);
            let members: Vec<&str> = listing
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let ok = members == ["test.o", "asm.o", "plus.o"];
            record_check("llvm-ar-table", ok, format!("members={members:?}"));
        }
        Ok(o) => record_check(
            "llvm-ar-table",
            false,
            format!(
                "status={:?} stderr={}",
                o.status.code(),
                String::from_utf8_lossy(&o.stderr).trim()
            ),
        ),
        Err(e) => record_check("llvm-ar-table", false, format!("{e:?}")),
    }

    println!("passed {passed}/{total}");
    let tag = if passed == total { "ok" } else { "fail" };
    sex_std::record(&format!("[clangprobe.{tag}] passed={passed}/{total}"));
    if passed != total {
        std::process::exit(1);
    }
}
