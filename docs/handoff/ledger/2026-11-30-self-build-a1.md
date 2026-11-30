# 2026-11-30: Self-build A1, a SexOS program compiled on the x17 inside Crossdress Linux

Plan: `docs/handoff/SELF_BUILD_PLAN_2026_11_30.md` (Andreas: SexOS builds its own image on
the x17). Path A, stage A1: the Linux build toolchain runs in a real Linux guest in a Drag
VM (`run drag`, Crossdress Linux L1). No kernel, server or image change.

- `scripts/selfbuild/bundle_source.py PACKAGE OUT`: the package, the in-tree crates it
  depends on, a workspace of only those, the target file, the tree's lock cut down, and
  `vendor/` with the crates.io sources (the standard library's too, for `-Z build-std`).
  Builds with `cargo build --offline --locked`. Git dependencies are refused for now.
- `scripts/selfbuild/make_guest.sh PACKAGE OUT`: `selfbuild-vmlinuz` (Ubuntu's stock
  kernel: virtio-mmio and virtio-blk built in, unlike Alpine's) and `selfbuild-initrd`
  (zstd newc: BusyBox, glibc, gcc as linker, the pinned toolchain with `rust-src`, the
  bundle, `tools/selfbuild/init`). About 15 MB and 185 MB; 770 MiB unpacked.
- `tools/selfbuild/init`: builds with the image build's own cargo command for a program,
  reports `selfbuild: built package=... bytes=... sha256=... seconds=...`, writes the ELF
  to the start of `/dev/vda` and reads it back, then powers off.
- On SexOS: `run drag @selfbuild-vmlinuz @selfbuild-initrd @OUT_FILE mem=2048`, where
  OUT_FILE is an existing file of a few MiB; afterwards it is the program. The `@` form
  for files given from Spindle comes with Crossdress Linux L1 (#913); without it,
  `kernel=... initrd=... disk=...` with files in Drag's own folder.
- Check `scripts/selfbuild/qemu_check.py` and workflow `selfbuild-guest` (own workflow,
  runs only when these files change): the guest under plain QEMU, one CPU, 2 GB,
  virtio-mmio disk; the disk must start with the program the guest reported, and it must
  pass `key_bytes.py`.

x17 receipt: pending (test 56 carries #913).
