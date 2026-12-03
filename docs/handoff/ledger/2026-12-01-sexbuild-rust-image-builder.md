# B4 sexbuild: Rust image builder

- Added `tools/sexbuild`, a standalone std-only Rust driver for the sealed build
  spec, ABI and contract checks, stage receipts, ELF key-byte retries, firmware
  packs, FAT boot image, ISO9660/El Torito image, and Limine BIOS installation.
- Added `sexbuild-parity` to the nightly full run and manual workflow. It compares
  the shell and Rust builders' staged files, FAT contents, ISO contents and boot
  records, then boots the Rust-built image. It stays outside the required PR
  rollup until repeated nightly runs are green. The required host job runs the
  builder's unit tests on every code PR. The shell entrypoint remains in place.
- The build keeps `rust-lld` by default. Wild is opt-in through `SEXOS_LINKER` and
  `SEXOS_WILD_GROUPS`, matching the B5 track.
- Host proof on arm64 macOS: `cargo test --locked --manifest-path
  tools/sexbuild/Cargo.toml` (14 passed), release build, stable rustfmt check,
  and workflow YAML parse. The test suite includes differential FAT, ISO and
  Limine checks against available host tools.
- Pending proof: the nightly parity and boot job on x86_64 Linux; compilation and
  execution as `x86_64-sex-std` depends on B1 process and filesystem support.
