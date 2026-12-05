# Patches for the pinned cargo source (path B6)

`scripts/selfbuild/build_cargo.sh` applies `*.patch` here, in lexical order, to
`src/tools/cargo` (and one vendored crate) inside the same official
`nightly-2026-07-22` Rust source archive that `build_rustc.sh` verifies. The result is
cargo as one static SexOS program with no C code.

Every change is behind `target_os = "hermit"` (the ABI name of `x86_64-sex-std`), so
the patched source still builds unchanged for Linux, macOS and Windows.

- `0001-sexos-host-arms.patch`: SexOS arms beside the unix and windows ones. Terminal
  width from `COLUMNS`, child stdout and stderr read by two pump threads (no `poll`),
  `exec_replace` runs the child and returns its status, path bytes as UTF-8, no
  symbolic links (callers copy), unsupported file locks are skipped, and the link to
  `crates/sex-std` (through the `sexos-repo` link in the work folder).
- `0002-no-c-libraries-on-sexos.patch`: the parts of cargo that sit on libgit2,
  gitoxide, libcurl and SQLite become small Rust stand-ins:
  - `sources/git/sexos.rs`: git dependencies report that they are unavailable.
  - `sources/registry/remote_sexos.rs`: git-index registries likewise.
  - `ops/cargo_package/vcs_sexos.rs`: `cargo package` records no VCS information.
  - `util/network/http_async_sexos.rs`: the HTTP client. Every request reports that
    network registry access is not available yet. This is the file a real client
    over `std::net` and the system TLS replaces (sparse registries).
  - `workspace/global_cache_tracker_sexos.rs`: no last-use database, no automatic
    cache cleaning.
  - `sources/path.rs` lists package files by walking the folder.
- `0003-tar-portable-arms-on-sexos.patch`: `tar` takes the portable arms it already
  has for wasm.

The crates cargo still names but must not compile from C are replaced with
`[patch.crates-io]` entries pointing at `scripts/selfbuild/cargo-sexos/`:
`git2`, `git2-curl`, `libgit2-sys`, `curl`, `curl-sys`, `rusqlite`, `gix`, `opener`
(stand-ins), and `filetime`, `home`, `is_executable` (small ports over plain std).
Each carries the exact version of upstream's lock file. `cargo-sexos/Cargo.lock` is the
lock file the build uses (`--locked`).

What works after this: everything that needs no network and no git: `build`, `check`,
`metadata`, `tree`, `vendor`ed and local-registry sources, path dependencies.
What reports "not available yet": git dependencies, git-index registries, sparse
registries and publishing (network client), `cargo doc --open`.

One build flag matters: `--cfg sha2_backend_soft="compact"`. sha2 0.11's unrolled
SHA-256 compiles to `rol $0xf` then `add %ebp,%edi`, whose bytes contain WRPKRU
(`0f 01 ef`); the kernel refuses that in code pages and no section shuffle can move it.
