# rustc on SexOS: outstanding interfaces and proof

Status: a static SexOS rustc ELF has built and run on the current image, and
compiled a native `no_std` object. A linked application and proc-macro fixture
remain open. This is the dependency list for B1 (std), B2 (runtime loading),
B3 (rustc), and B5 (linker); see the [B3 ledger](ledger/2026-11-30-rustc-source-bootstrap.md)
and its checked-in guest receipts for exact artifact hashes.

## Reproducible source

`scripts/selfbuild/build_rustc.sh` checks that the active `rustc` reports commit
`0e29c21d93abc9bdc330182be1fbd33cfd5fee68`, the repository's
`nightly-2026-07-22` pin. It downloads the corresponding official
`rustc-nightly-src.tar.xz` archive and verifies SHA-256
`2a9f2c6ecc9a00ac1abd7f17ba666bf9816f792f74ef77f99da3cc8c2abea45b`.
The Rust GitHub commit was not fetchable when this work began; substituting another
commit would invalidate the toolchain match. The official archive includes the
compiler, library, bootstrap sources and Cranelift backend.

`--prepare-only` verifies and overlays the source. `--dry-run` also parses the
bootstrap configuration and proves its stage graph: a native stage 1 compiler,
then a stage 2 `x86_64-sex-std` host compiler with Cranelift as the sole requested
codegen backend. A later full arm64 Mac build linked the SexOS `rustc` ELF
and passed the current-image version and object compilation gates.

Bootstrap needs LLVM for its temporary **Mac** compiler: the pinned Cranelift
backend failed on aarch64 `core`/`compiler_builtins`. The build config selects
LLVM only for the native host and Cranelift only for `x86_64-sex-std`.
`-Cprefer-dynamic` on the native host also keeps its driver and Cranelift dylib
on the same compiler globals; without it, a stage 1 compile aborted at
`rustc_data_structures/src/jobserver.rs:89` with an uninitialized client.

## Interface status and remaining gates

| Interface or constraint | Current evidence | Owner / next proof |
| --- | --- | --- |
| Fully static driver and backend | The pinned-source patch stack linked a 65,132,888-byte ELF with static Cranelift. It has no `PT_INTERP` or `DT_NEEDED` and passed current-image guest version and `no_std` object gates. | B3: reproduce on Linux CI and link a runnable app. |
| File writes and atomic rename | `rustc` writes metadata and output via temporary files. `x86_64-sex-std` must implement the paths through the program's own file authority. | B1: std filesystem gate for create/write/rename/fsync/set_len/file times. B3: compile a no_std hello object. |
| Linker invocation | The compiler's normal link phase spawns a linker. | B1: child process with inherited stdio and pipes. B5: a SexOS `wild` executable or a verified in-process libwild integration. |
| File memory maps | Compiler crates use mmap for input and metadata where available. | B1/B3: safe read fallback or read-only mapping, then a large source compile. |
| Signals, stack growth, jobserver, file locks | Host assumptions are scattered through compiler dependencies. | B3: record exact failing call sites from a full build and `rustc --version` gate; B1 implements required std behavior. |
| Large program loading | The ELF is 1,975,976 bytes below the 64 MiB per-file cap but only 926,888 bytes below the 66,059,776-byte effective physical store capacity after its directory. `install_program.fits` passed. | B3: keep checking effective fit on every rebuild. |
| Proc macros | They require dynamically loaded host code. | B2: prove `dlopen`/`dlsym` on a SexOS std program before the proc-macro gate. |
| Host dylib loader | Patch `0006-sexos-loader-mmap-shims.patch` selects B2's SexOS loader only for the Hermit compiler and upstream for Mac bootstrap. The full compiler built and ran; dynamic proc-macro loading itself remains unproven. | B2/B3: QEMU proc-macro fixture through `sex_std::dl`. |

The static-link obstacle can be reproduced without a full compiler build after
`bash scripts/selfbuild/build_rustc.sh --prepare-only --work-dir /tmp/sexos-rustc`:

```sh
rg -n 'crate-type = \["dylib"\]' \
  /tmp/sexos-rustc/rustc-nightly-src/compiler/rustc_driver/Cargo.toml \
  /tmp/sexos-rustc/rustc-nightly-src/compiler/rustc_codegen_cranelift/Cargo.toml
rg -n 'no dylibs built for codegen backend|is_dylib\(f\)' \
  /tmp/sexos-rustc/rustc-nightly-src/src/bootstrap/src/core/build_steps/compile.rs
```

Changing only the two crate types to `rlib` would leave bootstrap's backend
discovery with no dylib to install. The candidate patch retains the dylib
outputs for bootstrap, adds rlib outputs, and injects Cranelift directly for
the SexOS host. The linked ELF inspection and current-image gates show that
this static candidate runs for version queries and `no_std` object compilation.

The direct injection is in `rustc_driver_impl`: its Hermit-only Cargo dependency
points at `rustc_codegen_cranelift`, `interface::Config.make_codegen_backend`
constructs that backend, and the early `-vV`/`-Cpasses=list` path does the same.
`rustc-main` still calls `rustc_driver::main()`, so it receives this behavior
through the driver implementation. The Cranelift crate does not import
`rustc_driver` on Hermit, avoiding an rlib dependency cycle. Native bootstrap
continues to use the upstream dylibs. The linked ELF has no dynamic
interpreter or needed libraries. Its current runtime proof does not exercise
proc-macro loading.

## Evidence still required for B3 completion

### Proc-macro target gap after the compiler ELF

The build currently uses `x86_64-sex-std.json`. It already has PIC, but its
`tls-model` is `local-exec` and it does not set `dynamic-linking`. A native
proc-macro host target needs `dynamic-linking = true` and `global-dynamic` TLS,
as `x86_64-sex-std-so.json` demonstrates. The shared crate must link with
`-shared`, while `scripts/sexos_build_trace.sh` currently adds `-pie` to every
unit. Keep the current compiler build target until a no-proc-macro ELF links;
then test a separate proc-macro build and inspect its ELF relocations and
dynamic dependencies before changing the default target or build flags.

1. Repeat the pinned-source cross-build in Linux CI; the arm64 Mac build and
   current-image version and `no_std` object gates passed.
2. QEMU: `rustc hello.rs --target x86_64-sex-app.json`, link and execute its output.
3. Proc-macro fixture after B2, with no alternate loading mechanism.
