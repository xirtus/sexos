# Native cargo (path B6): builds as a SexOS program with no C code

2026-12-05, mega wave lane L04.

- `scripts/selfbuild/build_cargo.sh`: cross-builds cargo for `x86_64-sex-std` from
  `src/tools/cargo` in the pinned Rust source archive (the one `build_rustc.sh`
  verifies). About 3 minutes on 4 cores; 15.1 MB stripped static PIE, no `PT_INTERP`,
  no `DT_NEEDED`, no refused protection-key bytes (linked through `rustc_link.py`).
- `patches/cargo-sexos/` (3 patches, all behind `target_os = "hermit"`) and
  `scripts/selfbuild/cargo-sexos/` (11 small crates that stand in for libgit2, libcurl,
  SQLite, gitoxide and three platform helpers). Details: `patches/cargo-sexos/README.md`.
- `scripts/selfbuild/cargo_version_gate.py` and CI job `native-cargo` (narrowed by
  inputs in `scripts/ci_paths.conf`): `cargo --version` and `cargo -vV` on the current
  image in QEMU.

Not in this slice: a build driven by the native cargo (needs native rustc, the sysroot
and a linker staged together; next slice), and network registry access.

Found on the way: sha2 0.11's unrolled SHA-256 contains the WRPKRU byte triple inside
one function (`rol $0xf` + `add %ebp,%edi`). A section shuffle cannot fix that; cargo
is built with `--cfg sha2_backend_soft="compact"`. Any other program that pulls
sha2 0.11 will meet the same refusal.

No kernel, server or Shell changes. No ABI change.
