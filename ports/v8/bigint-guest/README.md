# V8 BigInt on SexOS

This probe executes V8's native BigInt left shift and mixed-sign XOR on multi-limb inputs in an x86-64 SexOS process. A freestanding C++ caller checks the returned limbs. A Rust entry point reports the result over the guest serial port and finishes the task. Running JavaScript still requires a V8 isolate and the engine runtime.

The six files in `../upstream/src/bigint` and `../upstream/LICENSE` come verbatim from V8 12.4.254.21 at commit `8ab91836885699b9ef686c3a30df4778501ef7d1`. [Upstream source](https://github.com/v8/v8/tree/8ab91836885699b9ef686c3a30df4778501ef7d1/src/bigint).

From the repository root, set the include paths to the target libc++ prefix and the target C include directory. The build uses Clang, the repository's pinned Rust nightly, and llvm-readelf. The gate creates its own scratch disk and requires QEMU and a SexOS ISO with the program store launcher.

```sh
SEXOS_LIBCXX=/path/to/libcxx MUSL_INCLUDE=/path/to/include-c \
  CARGO_TARGET_DIR=/tmp/v8-build ports/v8/bigint-guest/build.sh
SEXOS_GATE_MEMORY=4G python3 scripts/v8_bigint_guest_gate.py \
  --iso /path/to/sexos.iso --elf /tmp/v8-build/x86_64-sex-app/release/v8bigint \
  --out /tmp/v8-proof
```

The gate correlates the loaded program's task ID with its arithmetic result and terminal status. It saves serial output and an ELF digest in the output directory.
