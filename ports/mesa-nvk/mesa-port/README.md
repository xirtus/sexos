# Mesa 25.0.3 native NVK build pilot

The pilot links ordinary C and Rust programs for the SexOS x86-64 runtime, then configures Mesa's headless nouveau Vulkan driver for the same host. The C program uses constructors, allocation, and compiler-generated 128-bit division. The Rust program uses the upstream NAK bit-extraction library. Both produced static PIEs with a nonzero entry and no ELF interpreter. Verification covered compilation and linkage on the build host.

## Replay offline

Run from the repository root. Supply the original tarball, an SDK output from `scripts/selfbuild/build_llvm_sexos.sh` containing `include-c` and `libcxx/include/c++/v1`, and a new output directory. The script verifies SHA-256 `5ff426ed6ce0588fd96d18975bdff451ae2ab2fe98b5d1528842ee71ec66711b`, uses Cargo offline with the pinned toolchain and patched SexOS standard library, and disables Meson wrap downloads. Supply the five release wrap archives (paste, proc-macro2, quote, syn and unicode-ident) through `MESA_WRAP_CACHE`; Mesa verifies their hashes. The existing `scripts/ga104_nak_sm86/build.sh` shows the upstream URLs and filenames. Cache the repository's SexOS Rust dependencies and the pinned nightly's rust-src beforehand. All generated sources, objects, the resolved Cargo lock, runtime and logs go under the output directory. [Mesa release archive](https://archive.mesa3d.org/mesa-25.0.3.tar.xz) · [Mesa Meson build guide](https://docs.mesa3d.org/meson.html) · [Meson cross-file reference](https://mesonbuild.com/Cross-compilation.html)

```sh
MESA_WRAP_CACHE=/cache/mesa-wraps ports/mesa-nvk/mesa-port/pilot.sh /cache/mesa-25.0.3.tar.xz /cache/sexos-llvm-out /tmp/nvk-pilot
```

Observed host setup was Apple arm64, Homebrew Clang/LLVM/LLD 23.1.5, Meson 1.12.1, Ninja 1.13.2, pkgconf 3.0.10, Python 3.13.14, Mako 1.3.10, packaging 25.0, MarkupSafe 3.0.3, PyYAML 6.0.3 bindgen-cli 0.72.1 and cbindgen 0.28.0. Rust was nightly-2026-07-22 (1.99.0-nightly, 0e29c21d9). The existing LLVM SDK recipe pins LLVM source revision `52ed14fcd56afc30f9cccd8ca8ce237c2eef7e04` and defaults to musl 1.2.5 C headers. C/C++ use the x86-64 freestanding ELF triple; Rust uses the repository's `x86_64-sex-std.json` and `sex-std`. Use the following host-tool preparation before disconnecting if these tools are missing.

```sh
python3.13 -m venv /tmp/nvk-python
/tmp/nvk-python/bin/pip install Mako==1.3.10 packaging==25.0 MarkupSafe==3.0.3 PyYAML==6.0.3
cargo +stable install --locked --version 0.72.1 --root /tmp/nvk-tools bindgen-cli
cargo +stable install --locked --version 0.28.0 --root /tmp/nvk-tools cbindgen
export PATH="/tmp/nvk-python/bin:/tmp/nvk-tools/bin:/opt/homebrew/opt/llvm/bin:$PATH"
```

## Native C executable link

The compiler profile in `cc.py` adds the native runtime only for executable links. The generated static library contains the existing `sex-std` startup, `sex-libc`, the configured standard library and compiler builtins. At process entry `_start` initializes TLS and obtains argv/environment, then calls std's `runtime_entry`. LLD wraps the subsequent call to `main` with `crt.rs`, which runs the ordinary C program through `sex_libc::posix::run` to initialize libc, run constructors, and handle exit. Rust executables retain their own entry path. No standalone Linux libc or alternate kernel syscall ABI is linked.

The previously failing Mesa 25.0.3 atomic expression and 64-bit atomic check both pass at link time, as does `clock_gettime`. In the linked `crt-smoke`, `llvm-nm` resolved `_start`, `runtime_entry`, `__wrap_main`, `main`, `calloc` and `__udivti3`. Its undefined-symbol table was empty. An intentionally missing external symbol failed the link. Neither smoke program has been executed on x17.

Mesa next looked for `dlopen` and required `-ldl`. The release's `src/util/u_dl.c` already supports platforms without dynamic loading. The one target-specific Meson change skips the libdl probe for the direct-linked SexOS program. It leaves dynamic loading unavailable and preserves all other platforms' checks.

## First remaining build failure

Meson generated the nouveau ICD build graph (195 project targets). Ninja produced Mesa compiler C objects, generated NIR headers, and Rust bindings. For libclang, the pilot supplies the x86-64 freestanding triple and target headers through `BINDGEN_EXTRA_CLANG_ARGS`. Meson's automatically forwarded Rust target is a JSON filename, which libclang cannot parse as a triple. The SDK's C headers use POSIX.1-2008 feature visibility for declarations such as `nanosleep` and `clock_gettime`.

In `src/util/anon_file.c:146`, Clang reports an undeclared `asprintf` while compiling the fallback that creates a temporary, unlinked file for Mesa. The SDK's musl header exposes that prototype under BSD/GNU feature visibility. The target runtime exports `vasprintf` but lacks the variadic `asprintf` entry. Exposing every GNU prototype instead also creates a conflicting `secure_getenv` declaration in Mesa's fallback when its symbol probe correctly fails. A scoped libc port could forward the variadic arguments to the existing formatter and publish matching declarations. The separate question for a native ICD is which consumers need shared file descriptors or genuinely shared memory; GPU resources need owner-authorized PD53 mappings.

Replay the focused checks in the output directory:

```sh
llvm-nm crt-smoke | rg ' (_start|runtime_entry|__wrap_main|main|calloc|__udivti3)$'
llvm-nm -u crt-smoke
rg '64bit atomics|atomic builtins required|clock_gettime|Build targets in project' configure.log
rg -m 2 'FAILED:|error:' build.log
```

The remaining NVKMD discovery, VAS and execution backend still require actual SexOS implementation. This compile attempt produced no usable ICD or physical-device result.
