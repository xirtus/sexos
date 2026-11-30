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
- Patch `0006` was checked against the same SHA-256-verified Rust source
  archive. It gates the dynamic loader implementation off on Hermit and returns
  `DylibError::DlOpen` for proc macros until B2 supplies `sex_std::dl`. This
  patch has not gone through another full compiler build.

## Remaining gate

The host dylib patch still needs a full cross-build, ELF dependency inspection,
and `rustc --version` QEMU gate. The static patch is a candidate, not a proven
SexOS compiler. No kernel or server files changed.
