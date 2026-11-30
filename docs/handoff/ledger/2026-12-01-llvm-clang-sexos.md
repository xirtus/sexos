# 2026-12-01: LLVM and Clang on SexOS (Path B7)

This branch stages an X86-only LLVM 22.1.8 static build, native `llvm-ar` and
`clang` wrappers for `x86_64-sex-std`, an `llvm-config` bridge for the Rust LLVM
backend, and a QEMU gate for C11, C++20, assembly and archive operations. The
source is pinned to rust-lang/llvm-project revision
`52ed14fcd56afc30f9cccd8ca8ce237c2eef7e04`; the SexOS adaptations are
kept in `patches/llvm-sexos/`.

The build stays outside the checkout in `SEXOS_LLVM_WORK_DIR`; `clang` uses the
in-process `-cc1` path, and the wrappers link the existing SexOS C library and
static libc++/libc++abi. No kernel or server interface changes.

## Proof and limits

- `python3 -m unittest scripts.tests.test_selfbuild_llvm`: six host checks pass.
- `bash -n scripts/selfbuild/build_llvm_sexos.sh`: passes.
- Full-scope CI `llvm-sexos` runs the host checks and the complete native
  cross-build, verifies ELF PIE format, loader-clean bytes, no shared-library
  dependencies, and combined store capacity, then uploads binaries and logs.
  Its first remote run is pending; this is a host build proof, not a QEMU run.
- On the arm64 Mac, the native cross-build produced stripped ELF PIE files:
  `clang` 55,122,968 bytes (`SEX_LAYOUT_SEED=16`), `llvm-ar` 7,527,328
  bytes, and `clangprobe` 507,864 bytes. Each passes `scripts/key_bytes.py`.
  The three use 63,159,296 bytes with sector padding and directory entries,
  fitting the 66,060,288-byte disk program store with 2,900,992 bytes free.
- Current-image QEMU gate passed against the master image from CI run
  `46347967623` (source commit `111eb661b`): `clang --version` and
  `llvm-ar --version` both exited with status 0, and `clangprobe` passed 6/6
  checks: C11 ELF object, preprocessed x86-64 `.S` object, C++20 ELF object,
  `llvm-ar` archive creation and member listing, plus the version check.
  The exact command was `python3 scripts/clang_sexos_gate.py --iso
  /Users/xmacbookm5/Projects/Sex/.worktrees/path-b-runtime-image/sexos-v1.0.0.iso
  --source-disk /tmp/b7-blank-source.img --out /tmp/b7-clang-qemu-r2`.
  Local evidence: `/tmp/b7-clang-qemu-r2.log` and
  `/tmp/b7-clang-qemu-r2/clang-sexos-serial.log`.
- The full image built natively on SexOS is still outstanding. A host
  cross-build and a program-level QEMU compilation gate do not establish
  that final milestone.

The C catalog API is unavailable in SexOS. The wrapper's `catopen` reports an
unavailable catalog and `catgets` preserves the caller's default message, so
libc++ localization can link without implying a message catalog service.
The static C glue also supplies the single-locale and small host C ABI gaps
used by LLVM/Clang. These are scoped to the tool wrapper, not the kernel.
