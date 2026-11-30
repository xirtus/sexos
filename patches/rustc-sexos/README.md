# Patches for the pinned Rust compiler source

`scripts/selfbuild/build_rustc.sh` applies `*.patch` here, in lexical order, to the
official `nightly-2026-07-22` Rust source archive. Keep each upstream change in a
small patch, with a short explanation and source hash in its header. The existing
`patches/rust-std/` overlay supplies the SexOS std process and path implementations.

No compiler source patches are committed yet. The pinned compiler still declares
both `rustc_driver` and `rustc_codegen_cranelift` as dylibs. A static compiler patch
must also change bootstrap's backend installation assumptions before a full build
can meet B3's no-dylib requirement.
