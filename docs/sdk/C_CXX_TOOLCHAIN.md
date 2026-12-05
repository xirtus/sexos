# The shared C and C++ toolchain (sysroot)

One sysroot builds every C and C++ port that runs as a SexOS program: WebKit, Mesa,
ICU, CPython, SDL games, DXVK. Port threads use it as is and send missing C library
functions to its owner (mega wave lane L05) instead of patching `sex-libc` on their
own. C++ stays outside the core system: each port is a sandboxed program
(docs/DESIGN_GUARDRAILS.md section 7). Nothing here touches the kernel.

## Build it

```sh
# Linux (CI runners, cloud boxes): clang 20 + LLVM tools 20, musl headers
sudo apt install clang-20 lld-20 llvm-20 musl-dev cmake ninja-build meson pkgconf
# macOS: brew install llvm   (Homebrew's clang is found on its own)

bash scripts/build_sysroot.sh                      # about 2 min after libc++ is built
SEXOS_SYSROOT_PACKAGES="icu" bash scripts/build_sysroot.sh   # with optional packages
```

| What | Where |
|---|---|
| Compiler choice | `scripts/sexos_clang.sh`: `SEXOS_CLANG`/`SEXOS_CLANGXX`, default newest clang-21/20/19 on PATH, then Homebrew llvm. Clang 19 or newer is required (libc++ 20 headers). |
| libc++ 20 (libc++, libc++abi with libunwind) | `scripts/build_libcxx.sh` -> `target/libcxx` (`LLVM_TAG`, default `llvmorg-20.1.8`; `SEXOS_LIBCXX` = install folder). `target/libcxx/bin/clang(++)` link to the compilers that built it. |
| Sysroot | `scripts/build_sysroot.sh` -> `target/sexos-sysroot` (`SEXOS_SYSROOT` to move it) |
| C and C++ compilers | `<sysroot>/bin/x86_64-sexos-clang`, `x86_64-sexos-clang++` (the clang that built libc++ is written in) |
| Linker driver | `<sysroot>/bin/x86_64-sexos-ld` (ld.lld; static PIE; loader-clean code) |
| Binary tools | `<sysroot>/bin/x86_64-sexos-{ar,ranlib,nm,objcopy,strip}` (LLVM of the same release) |
| pkg-config | `<sysroot>/bin/x86_64-sexos-pkg-config` (only `.pc` files in the sysroot, `--static`) |
| CMake | `-DCMAKE_TOOLCHAIN_FILE=sdk/cmake/sexos-toolchain.cmake` (`SEXOS` is true in CMake) |
| Meson | `--cross-file <sysroot>/meson-cross.ini` (template `sdk/meson/sexos-cross.ini`; `host_machine.system() == 'sexos'`) |
| Autotools | `--host=x86_64-unknown-linux-gnu CC=<sysroot>/bin/x86_64-sexos-clang CXX=...clang++ AR=...-ar` |
| Packages | `scripts/sysroot_packages/<name>.sh SYSROOT` installs headers, `.a` and `.pc` into the sysroot (ICU 74.2 first) |
| What libc lacks | `<sysroot>/lib/sexos-libc-missing.txt`; the headers mark each missing function unavailable, so a call fails at compile time with its name |

In C and C++ code `__sexos__` is defined. Programs are single static PIE images: no
shared libraries, `dlopen` only for the std target's own `.so` rules. The code model
is SSE2 without AVX and without a red zone (the program target's rules); a port that
wants AVX uses run-time dispatch with target attributes.

## Rules for port threads

* Never copy headers or libraries next to the sysroot: `CMAKE_SYSROOT` hides every
  other prefix. Put them in with a `scripts/sysroot_packages/<name>.sh` script.
* A missing function: check `sexos-libc-missing.txt`, then ask the L05 thread (or send
  a PR touching only `crates/sex-libc`). No `#define` stubs in port patch sets.
* `pthread`: mutexes, condition variables, rwlocks, once, keys, barriers, spinlocks and
  semaphores are real (program workers). Signals are never delivered: `sigaction` and
  the masks are recorded and do nothing, as on WASI.
* The CI cache key of the sysroot is the hash of the scripts above and `crates/sex-libc`.
