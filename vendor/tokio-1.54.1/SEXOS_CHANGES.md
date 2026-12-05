# tokio 1.54.1 for SexOS

Upstream: crates.io tokio 1.54.1 (MIT). Patched in Cargo.toml's `[patch.crates-io]`.

SexOS programs build for std's Hermit target (`x86_64-sex-std.json`, `os = "hermit"`).
mio already supports Hermit (its `poll(2)` selector and `eventfd` waker); tokio has
no Hermit cfgs, so its `net` module referred to `cfg(unix)` items that do not exist there.

Changes, all mechanical:
- Every `target_os = "wasi"` in `src/` reads `any(target_os = "wasi", target_os = "hermit")`:
  Hermit takes WASI p2's paths (std::os::fd traits, no Unix-only socket options).
- Cargo.toml: `libc` is a dependency for Hermit as for WASI; the `[[test]]`/`[[bench]]`
  targets and `tests/` were dropped (not built here), as was CHANGELOG.md.

To update: copy the new release, redo the sed (`s/target_os = "wasi"/any(target_os = "wasi", target_os = "hermit")/g`
over `src/`) and the libc target line, rebuild `apps/stdnet-async`.
