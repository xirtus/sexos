# The AArch64 bring-up image is its own crate (2026-12-05)

Part of the kernel half-size work (stage 5).

## What changed

- `kernel/src/arch/aarch64/*` moved to `kernel-arm64/src/*`, package
  `sex-kernel-arm64` (same bin name, same features `arm64` and
  `arm64-require-poe`, same linker script `kernel/aarch64-linker.ld`, same
  target file `aarch64-sex.json`). `mod.rs` is gone; `main.rs` declares the
  modules.
- `kernel/Cargo.toml` loses the two features and the second bin;
  `kernel/src/arch.rs` loses its aarch64 arm.
- `scripts/build_arm64_phase2.sh`, the `arm64_phase{2,3,4,5}_gate.sh` gates and
  `no_per_process_tables_gate.sh` read the new path.
- Kernel budget 33,500 to 32,200 (kernel 33,502 to 32,125 formatted code lines).

## Why

The image never used a line of the x86 kernel (zero `crate::` paths, zero
dependencies) and the x86 kernel never used a line of it. Kept in the kernel
crate it had to compile the kernel library for AArch64 first, and that had
stopped working: `scripts/build_arm64_phase2.sh` failed on master with 695
errors in x86-only code. As its own crate it builds again.

## Proof

- `scripts/build_arm64_phase2.sh` produces the image (ELF, AArch64, static).
- x86 kernel `cargo check`; `scripts/no_per_process_tables_gate.sh`;
  `python3 -m unittest discover -s scripts/tests` (1,515 tests).
- Not done: a QEMU boot of the ARM image (no `qemu-system-aarch64` in the
  build container; the phase gates need the Mac toolchain paths). The x86
  kernel is byte-for-byte the same source apart from the removed cfg arm, so
  no x17 run is needed.
