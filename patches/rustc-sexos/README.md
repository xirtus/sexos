# Patches for the pinned Rust compiler source

`scripts/selfbuild/build_rustc.sh` applies `*.patch` here, in lexical order, to the
official `nightly-2026-07-22` Rust source archive. Keep each upstream change in a
small patch, with a short explanation and source hash in its header. The existing
`patches/rust-std/` overlay supplies the SexOS std process and path implementations.

`0001-static-cranelift-host.patch` adds rlib outputs alongside upstream dylibs and
injects Cranelift directly into the driver for the SexOS host. The dylib outputs
remain for bootstrap's own artifact discovery. This patch has passed source
application, Cargo dependency resolution and bootstrap dry run. Patches `0002` to
`0005` address the first cross-build errors in vendored `memmap2`, `target-lexicon`,
the `ctrlc` dependency, and static sysroot lookup. Patch `0006` defers proc-macro
loading through the B2 `sex-libloading` shim on Hermit, and selects the B2
`sex-memmap2-0.2` shim for compiler memory maps. Native bootstrap retains the
upstream crates. A global Cargo patch rewrites the shims' own upstream fallback
dependencies, so the target-specific aliases in `0006` are intentional. The last
full build stopped in `rustc_metadata::host_dylib`; the shim patch has metadata
resolution proof only. An ELF dynamic dependency check remains mandatory before
calling B3 proven.

`0007-select-patched-vendor-crates.patch` keeps the pinned `target-lexicon`
host-name fix and `memmap2` stub fix selected when the source vendor replacement
is disabled to resolve the new shim dependencies. The first full build with
registry access otherwise selected an unpatched `target-lexicon` copy and
stopped at `Invalid target name: 'x86_64-sex-std'`.
`0008-static-cranelift-rustc-deps.patch` supplies the Hermit static backend
with explicit compiler crate dependencies. Bootstrap supplies them implicitly
to its usual backend dylib, but a regular `rustc_driver_impl` dependency did
not receive them and failed with E0463 at `rustc_middle` and 13 more imports.
