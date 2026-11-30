# B3: pinned rustc source bootstrap groundwork

Scope: source preparation and bootstrap configuration only. This is the first
reviewable slice of Path B3; it does not claim a working native compiler.

## Change

- `scripts/selfbuild/build_rustc.sh` verifies the active nightly's commit hash,
  downloads the matching official Rust source archive, checks its SHA-256, applies
  the existing SexOS std overlay and any small patches in `patches/rustc-sexos/`,
  then configures a stage 2 `x86_64-sex-std` compiler with Cranelift as the only
  requested codegen backend.
- `docs/handoff/RUSTC_ON_SEXOS_STUBS.md` records the missing interfaces and the
  static-link obstacle. It is the handoff to B1, B2 and the next B3 slice.
- `patches/rustc-sexos/0001-static-cranelift-host.patch` is a candidate for
  static linking: it adds rlib outputs for the driver and Cranelift, links
  Cranelift into the SexOS driver, and leaves upstream dylibs available to
  bootstrap. The pinned Rust `Cargo.lock` records the added dependency graph.

## Proof

- On an arm64 Mac with the repository's `nightly-2026-07-22`, the official
  `rustc-nightly-src.tar.xz` matched SHA-256
  `2a9f2c6ecc9a00ac1abd7f17ba666bf9816f792f74ef77f99da3cc8c2abea45b`.
- `bash scripts/selfbuild/build_rustc.sh --dry-run --work-dir /tmp/sexos-b3-work`
  succeeded and printed the native stage 1, SexOS stage 1 std, and SexOS host
  stage 2 compiler/Cranelift build graph.
- `bash -n scripts/selfbuild/build_rustc.sh` and `git diff --check` passed.
- The candidate patch applies and reverse-checks against the verified source.
  `cargo metadata --locked` resolves 678 packages, and the patched source's
  stage 2 bootstrap dry run still passes. These checks do not compile rustc.
- A full arm64 Mac build reached the SexOS compiler crates. Native stage 1 and
  stage 2 compilers and the SexOS stage 1 std built. Small pinned-source patches
  advanced through vendored `memmap2` stub signatures, the `target-lexicon`
  project target name, Hermit `ctrlc`, and static sysroot DLL lookup. Each was
  followed by another incremental build. The latest first error is
  `compiler/rustc_metadata/src/host_dylib.rs`: `libloading::Library` is
  configured out for the Hermit target. The compiler has **not** linked.
- The B2 loader and memory-map shims are wired into the pinned compiler source
  through Hermit-only aliased Cargo dependencies. Native bootstrap uses upstream
  `libloading` and `memmap2`. The temporary proc-macro no-loader fallback is
  removed. A global `[patch.crates-io]` fails because it also redirects the
  shims' own upstream fallback dependencies; the scoped aliases resolve.
- With the source archive's vendor replacement disabled, `cargo metadata
  --locked` resolves 707 packages on the patched source, including both host
  upstream crates and SexOS shim crates. The pinned vendor snapshot lacks `talc`,
  so this bootstrap currently uses crates.io. The SexOS std filesystem overlay
  is also applied to this compiler source.
- The first cold build with registry access reached the SexOS compiler host,
  then unpatched registry `target-lexicon v0.13.4` panicked at `Invalid target
  name: 'x86_64-sex-std'`. Patch `0007` selects the two already patched pinned
  vendor crates (`target-lexicon` and `memmap2 0.2`) through Cargo's path patch
  mechanism. The incremental cross-build is being repeated after that fix.
- The next SexOS host failure was E0463 in static `rustc_codegen_cranelift`:
  `rustc_middle` and 13 other compiler crates were unavailable to its ordinary
  Cargo dependency build. Bootstrap normally gives these to the backend dylib
  implicitly. Patch `0008` declares them as Hermit-only path dependencies;
  locked metadata resolves and the build is being repeated incrementally.
- With those dependencies available, the static Cranelift crate reached
  `Symbol::intern("x87")` and failed under inherited
  `-D rustc::symbol-intern-string-literal`. Patch `0009` locally allows that
  upstream call on Hermit; the build is being repeated incrementally.
- Patch `0009` compiled through static Cranelift and driver. The final
  `rustc-main` link then invoked macOS `cc` with GNU LLD flags (`-flavor gnu`,
  `--as-needed`) and failed. The pinned nightly's `rust-lld` cannot load
  `libLLVM.dylib` on this Mac, while bootstrap's downloaded CI LLVM `lld`
  runs. The build script now sets that CI `lld` as the explicit SexOS host
  linker. Its first link rejected bootstrap's C-wrapper `-Wl,` compression
  flag. The script now disables compressed debuginfo in bootstrap's `[rust]`
  section, and the incremental build is being repeated.
- Direct LLD then found `memcpy`/`memset`/`memmove`/`memcmp`/`strlen`/`bcmp`,
  `rust_psm_*`, and blake3 SIMD symbols undefined. macOS `ar` had produced
  empty archives from x86_64 ELF objects. The build script now configures
  bootstrap's CI LLVM `llvm-ar` for SexOS, which produced populated psm and
  compiler-rt archives; `rust_psm_*` disappeared from the next link failure.
  `compiler-builtins-mem` remains disabled for a std target in upstream
  bootstrap, and blake3's generated SIMD archive remained empty. Patches
  `0010` and `0011` enable the memory builtins only for SexOS std and select
  pure Rust blake3 hashing for the first compiler ELF. Their build is pending.

## Remaining gate

The static driver and Cranelift compiled, but the latest final link stopped on
memory builtins and blake3 symbols. Patches `0010` and `0011` are in the next
build. A linked ELF, dependency inspection, and `rustc --version` QEMU gate
remain. No kernel or server files were edited by B3.
