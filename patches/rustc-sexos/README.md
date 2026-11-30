# Patches for the pinned Rust compiler source

`scripts/selfbuild/build_rustc.sh` applies `*.patch` here, in lexical order, to the
official `nightly-2026-07-22` Rust source archive. Keep each upstream change in a
small patch, with a short explanation and source hash in its header. The existing
`patches/rust-std/` overlay supplies the SexOS std process and path implementations.

`0001-static-cranelift-host.patch` adds rlib outputs alongside upstream dylibs and
injects Cranelift directly into the driver for the SexOS host. The dylib outputs
remain for bootstrap's own artifact discovery. This patch has passed source
application, Cargo dependency resolution and bootstrap dry run. A full cross-build
and ELF dynamic dependency check remain mandatory before calling it proven.
