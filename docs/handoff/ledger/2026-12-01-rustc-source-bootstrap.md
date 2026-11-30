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

## Proof

- On an arm64 Mac with the repository's `nightly-2026-07-22`, the official
  `rustc-nightly-src.tar.xz` matched SHA-256
  `2a9f2c6ecc9a00ac1abd7f17ba666bf9816f792f74ef77f99da3cc8c2abea45b`.
- `bash scripts/selfbuild/build_rustc.sh --dry-run --work-dir /tmp/sexos-b3-work`
  succeeded and printed the native stage 1, SexOS stage 1 std, and SexOS host
  stage 2 compiler/Cranelift build graph.
- `bash -n scripts/selfbuild/build_rustc.sh` and `git diff --check` passed.

## Remaining gate

The pinned upstream source declares `rustc_driver` and `rustc_codegen_cranelift`
as dylibs, and bootstrap expects a backend dylib. A static driver/backend patch,
full CI cross-build, ELF dependency inspection, and `rustc --version` QEMU gate
are required before this can be called a SexOS compiler. No kernel or server
files changed.
