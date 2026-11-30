# rustc on SexOS: outstanding interfaces and proof

Status: source and bootstrap graph prepared; no SexOS rustc executable has been built or run.
This is a dependency list for B1 (std), B2 (runtime loading), B3 (rustc), and B5 (linker),
not a claim that these interfaces work.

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
codegen backend. The full build was attempted on an arm64 Mac and reached the
SexOS compiler crates; it has not linked a SexOS `rustc` ELF.

Bootstrap needs LLVM for its temporary **Mac** compiler: the pinned Cranelift
backend failed on aarch64 `core`/`compiler_builtins`. The build config selects
LLVM only for the native host and Cranelift only for `x86_64-sex-std`.
`-Cprefer-dynamic` on the native host also keeps its driver and Cranelift dylib
on the same compiler globals; without it, a stage 1 compile aborted at
`rustc_data_structures/src/jobserver.rs:89` with an uninitialized client.

## Required work before a runtime gate

| Interface or constraint | Current evidence | Owner / next proof |
| --- | --- | --- |
| Fully static driver and backend | In the pinned source, `compiler/rustc_driver/Cargo.toml` and `compiler/rustc_codegen_cranelift/Cargo.toml` each declare `crate-type = ["dylib"]`; bootstrap's `compile.rs` searches for backend dylibs. Candidate patch `0001-static-cranelift-host.patch` adds rlibs and direct backend injection while retaining dylibs for bootstrap. Its Cargo resolution and bootstrap dry run pass; the actual compiler has not been linked. | B3: full cross-build, inspect final ELF for dynamic dependencies, then QEMU gate. |
| File writes and atomic rename | `rustc` writes metadata and output via temporary files. `x86_64-sex-std` must implement the paths through the program's own file authority. | B1: std filesystem gate for create/write/rename/fsync/set_len/file times. B3: compile a no_std hello object. |
| Linker invocation | The compiler's normal link phase spawns a linker. | B1: child process with inherited stdio and pipes. B5: a SexOS `wild` executable or a verified in-process libwild integration. |
| File memory maps | Compiler crates use mmap for input and metadata where available. | B1/B3: safe read fallback or read-only mapping, then a large source compile. |
| Signals, stack growth, jobserver, file locks | Host assumptions are scattered through compiler dependencies. | B3: record exact failing call sites from a full build and `rustc --version` gate; B1 implements required std behavior. |
| Large program loading | `scripts/install_program.py` refuses an individual program above 64 MiB; the program store has a separate aggregate capacity. | B3: measure the final static ELF. If it exceeds 64 MiB, request a loader/store change from the kernel owner. |
| Proc macros | They require dynamically loaded host code. | B2: prove `dlopen`/`dlsym` on a SexOS std program before the proc-macro gate. |
| Host dylib loader | The last full cross-build stopped in `compiler/rustc_metadata/src/host_dylib.rs`: upstream `libloading::Library` is configured out for Hermit. Patch `0006-sexos-loader-mmap-shims.patch` now selects B2's SexOS loader only for the Hermit compiler, and the upstream crate for Mac bootstrap. `cargo metadata --locked` resolves this graph; it has not yet compiled. | B3: repeat the full build and inspect the ELF. B2: QEMU proc-macro fixture through `sex_std::dl`. |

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
the SexOS host. The full cross-build and linked ELF inspection decide whether
that candidate is sufficient.

The direct injection is in `rustc_driver_impl`: its Hermit-only Cargo dependency
points at `rustc_codegen_cranelift`, `interface::Config.make_codegen_backend`
constructs that backend, and the early `-vV`/`-Cpasses=list` path does the same.
`rustc-main` still calls `rustc_driver::main()`, so it receives this behavior
through the driver implementation. The Cranelift crate does not import
`rustc_driver` on Hermit, avoiding an rlib dependency cycle. Native bootstrap
continues to use the upstream dylibs. This is a source-level design check;
only inspection of the linked SexOS ELF can prove the final dependency set.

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

1. A full pinned-source cross-build with no LLVM codegen backend in the SexOS host and no runtime dylib dependency. The last attempt stopped in `host_dylib.rs` before linking; the shim patch has not been compiled.
2. QEMU: `rustc --version` from the program store.
3. QEMU: `rustc hello.rs --target x86_64-sex-app.json`, link and execute its output.
4. Proc-macro fixture after B2, with no alternate loading mechanism.
