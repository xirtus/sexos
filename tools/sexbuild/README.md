# sexbuild

`sexbuild` is the std-only Rust replacement for the host image-building pipeline.
It is a standalone Cargo package so it does not change the bare-metal workspace's
dependency graph or lockfile.

Build it with the pinned toolchain:

```sh
cargo build --locked --release --manifest-path tools/sexbuild/Cargo.toml
```

From the repository root, `tools/sexbuild/target/release/sexbuild build` runs the
sealed build. The default linker remains `rust-lld`. `SEXOS_LINKER=wild` enables
Wild for programs; `SEXOS_WILD_GROUPS=programs,std,servers,kernel` selects further
groups, using `target/wild/bin/ld.wild` or `SEXOS_WILD_BIN`.

`sexbuild verify-parity SHELL_DIR RUST_DIR` compares every staged file, the
recursive FAT tree and contents, and the ISO's file trees and boot records.
The full-scope `sexbuild-parity` CI job runs the host suite, builds an image with
the Rust driver from the same checkout as the shell-built image, compares them,
and boots the Rust-built image. Host fixture tests alone do not establish full
image parity or boot success.

The crate includes Rust implementations of the build checks, firmware packs,
FAT image, ISO9660/El Torito image, and Limine BIOS install. The production
driver invokes only Cargo and rustc; the optional architectural host-check command can
run the scripts declared by `spec/*.sexspec` as separate evidence.
