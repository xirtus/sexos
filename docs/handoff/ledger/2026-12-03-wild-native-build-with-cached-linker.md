# Native wild build works when the host linker comes from the cache

2026-12-03. `scripts/selfbuild/build_wild_sexos.sh` compiles libwild from the
checkout that `scripts/install_wild.sh` leaves in `WILD_WORK_DIR` and copies its
`Cargo.lock`. When CI restored `target/wild` from the cache, `install_wild.sh`
returned before making that checkout, and the job failed with
`cp: cannot stat '/tmp/sexos-wild-work/Cargo.lock'` (master's scheduled run since
2026-12-02, and PR #971).

`install_wild.sh` now takes `WILD_NEED_SOURCE=1`: it fetches the pinned commit and
applies `patches/wild/*.patch` even when the linker is cached, and only skips the
host build. `build_wild_sexos.sh` sets it.

Tests: with a stand-in cached linker and `WILD_NEED_SOURCE=1` the checkout, its
patches and `Cargo.lock` appear and no host build starts; without it the script
returns at once as before. CI: the `Pure-Rust linker (wild, programs)` job.
