# `cargo` on SexOS (`x86_64-sex-std`): OS / `std` Requirements & Stubs Ledger (Path B6)

Status: Path B6 (`gemini/b6-cargo-sexos`), paired with Path B1 (`std` for a compiler) and
Path B3 (`rustc` on SexOS, `docs/handoff/RUSTC_ON_SEXOS_STUBS.md`).

Cross-build status: the post-rebase clean patch replay produces a 16,248,128-byte static PIE Cargo ELF
that passes `key_bytes.py`. The current CI image at commit `111eb661b` runs
`cargo -vV` natively to `[std.exit] status=0` (host `x86_64-sex-std`, pure-Rust
HTTP and sex-tls backends). With B3's corrected native rustc ELF and five-file
sysroot staged, native `cargo metadata --offline --locked` resolves the vendored
two-package fixture and exits 0. Native sparse HTTP resolved, downloaded, and
unpacked its crate with the scoped Hermit extraction path; Cargo fetch exited 0.
Native offline build reaches `Compiling tinydep`. A scoped argfile fix launched
rustc, which then could not see Cargo's private `/bundle` files. Cargo now
requests B1's shared-folder launch for children; this needs a newer image.
The tested image predates B1 (#959).

Pinned upstream:
- Toolchain: `nightly-2026-07-22` (`rustc 1.99.0-nightly (0e29c21d9 2026-07-21)`)
- Cargo commit: `rust-lang/cargo` @ `3efb1f477e99b42974b982d939fd100303cdf7db` (`0.100.0` / `1.99.0-nightly`)
- Build script: `scripts/selfbuild/build_cargo.sh`
- Patch stack: `patches/cargo-sexos/*.patch`
- QEMU gate: `scripts/cargo_sexos_gate.py`

---

## 1. Zero-C Dependency Replacements in `cargo`

Every C library (`-sys` crate) in upstream `cargo` is removed from the dependency graph and `Cargo.lock`:

| Upstream C Dependency | Why Cargo Used It | SexOS Pure-Rust Replacement | Status |
|---|---|---|---|
| `curl` + `curl-sys` + `libnghttp2-sys` | RFC 2789 sparse HTTP registry (`index.crates.io`), `.crate` downloads (`static.crates.io`), publish/search API | `src/util/network/http_async.rs`: pure-Rust HTTP/1.1 client over `std::net::TcpStream` with `Keep-Alive` pooling, redirects (cross-origin `Authorization` stripped), `ETag`/`304`, chunked framing, and `flate2` gzip/deflate decoding | **Complete** (both `--offline` and `run +net` sparse HTTP/HTTPS work) |
| `openssl` + `openssl-sys` + `openssl-src` | HTTPS TLS verification for `crates.io` | `crates/sex-tls` (`features = ["open-web"]`): `sex_tls::open::{ClientCache, Session}` (`rustls` TLS 1.2/1.3 + `webpki-roots` + `RustCrypto` integer primitives + 1-RTT ticket resumption) | **Complete** (zero C, zero `ring` asm) |
| `libz-sys` | Transitive C zlib from `curl-sys` / `libgit2-sys` / `libssh2-sys` | Removed; `flate2` uses pure-Rust `zlib-rs` | **Complete** |
| `git2` + `libgit2-sys` + `git2-curl` + `libssh2-sys` + `gix` | `git = "..."` dependencies, legacy Git-cloned registry index, `cargo package` dirty-worktree check | Stubbed in `src/sources/git/{mod,source,utils}.rs` and `src/sources/registry/remote.rs` with explicit error advising vendored sources or `sparse+https://` registries; `src/sources/path.rs` uses Cargo's built-in `walkdir` + `ignore` walker; `src/util/vcs.rs` shells out to `git` CLI if installed | **Complete** |
| `rusqlite` + `libsqlite3-sys` | `$CARGO_HOME/.global-cache` SQLite last-use database for `cargo clean gc` | Replaced in `src/workspace/global_cache_tracker.rs` with an in-memory pure-Rust `GlobalCacheTracker` + `DeferredGlobalLastUse` | **Complete** |
| `blake3` (`cc` build-dep) | Optional C SIMD probes in `blake3/build.rs` | Enabled `blake3` `pure` feature in `Cargo.toml` | **Complete** |

---

## 2. `std` & Crate Gaps Worked Around in `patches/cargo-sexos/` (Input for B1)

The table below lists every place where `x86_64-sex-std` (`target_os = "hermit"` + `crates/sex-std`)
currently lacks or refuses an API `cargo` needs, how B6 works around it today without touching
`crates/sex-std`, and what Claude's **B1 (`std` for a compiler)** thread should land in `std` / `sex-std`
so these shims can shrink or disappear:

| Area | Exact `std` / Crate Call `cargo` Makes | Current Behavior on `x86_64-sex-std` (pre-B1) | B6 Workaround in `patches/cargo-sexos/` | B1 Target Fix in `sex-std` / `patches/rust-std` |
|---|---|---|---|---|
| **Atomic rename** | `std::fs::rename(from, to)` (`cargo_util::paths`, `FileLock::rename`, `tempfile::persist`, `cargo vendor`, `cargo install`) | `library/std/src/sys/fs/hermit.rs` returns `ErrorKind::Unsupported` before reaching `sex-std` | Routed through `cargo_util::paths::rename` and `crates/sexos-tempfile`, which call `sex_std::fs::rename` (`sys_rename`) directly on `target_os = "hermit"` | Overlay `std/src/sys/fs/hermit.rs` `rename` -> `sys_rename` in `scripts/sex_std_source.py` |
| **File truncate (`set_len`)** | `File::set_len(len)` (`ops/lockfile.rs`, `cargo_util::paths::write_if_changed`, `compiler/future_incompat.rs`, `context/mod.rs`) | `library/std/src/sys/fs/hermit.rs` returns `ErrorKind::Unsupported` | Routed through `cargo_util::paths::set_file_len`, calling `sex_std::fs::FileExt::truncate` (`sys_ftruncate`) on `target_os = "hermit"` | Overlay `File::truncate` -> `sys_ftruncate` in `std/src/sys/fs/hermit.rs` |
| **File copy** | `std::fs::copy(from, to)` (`cargo_util::paths::copy`, `link_or_copy`) | Copies bytes, then fails in Hermit `std` when calling `set_permissions` (`Unsupported`) | `cargo_util::paths::copy` calls `sex_std::fs::copy` (`io::copy` without `set_permissions`) on `target_os = "hermit"` | Make `File::set_permissions` a no-op `Ok(())` or wire `fs::copy` in `std/src/sys/fs/hermit.rs` |
| **Empty-folder `read_dir`** | `std::fs::read_dir(dir)` (`sources/directory.rs` on empty `vendor/`, `util/flock.rs` on fresh `target/`, `remove_dir_all`) | Hermit `std` treats `sys_getdents64 == 0` on first call as `Err(io::Error::from_raw_os_error(0))` | `cargo_util::paths::read_dir_entries` calls `sex_std::fs::read_dir` (treats `raw_os_error() == Some(0)` as empty `Vec`). **Note**: `walkdir` calling `std::fs::read_dir` directly on an empty subdirectory logs/skips the error in `mtime_recursive`, but fixing `read_dir` in `std` fixes `walkdir` everywhere | Fix `ReadDir` in `std/src/sys/fs/hermit.rs` when `sys_getdents64` returns `0` |
| **Canonicalize** | `std::fs::canonicalize(p)` (`util::try_canonicalize`, `paths::strip_prefix_canonical`) | Returns `ErrorKind::Unsupported` | Calls `sex_std::fs::canonicalize` with fallback to `std::path::absolute` / `normalize_path` | Overlay `canonicalize` in `std/src/sys/fs/hermit.rs` |
| **Registry tar extraction** | `tar::Entry::unpack_in` validates parents with `canonicalize`, then restores mtime and permissions | The current image rejects canonicalization, mtime restoration, and chmod | On Hermit only, Cargo validates normal archive path components, accepts only regular files/directories, and streams entry bytes to files without tar's metadata restoration | Supply canonicalization, timestamps, and chmod where meaningful; keep path validation when switching back to `unpack_in` |
| **`env::split_paths` & `join_paths`** | `std::env::split_paths` / `join_paths` (`compiler/mod.rs` `add_plugin_deps` on **every** `rustc` spawn, `paths::dylib_path`, `resolve_executable`) | `patches/rust-std/paths_sexos.rs` leaves `unsupported::{split_paths, join_paths}` active — **`split_paths` panics at runtime!** | Replaced with `cargo_util::paths::{split_paths, join_paths}` using `:` separator on `not(any(unix, windows))` | Wire `unix`-style `:` `split_paths` / `join_paths` in `patches/rust-std/paths_sexos.rs` |
| **`env::home_dir` & `current_exe`** | `std::env::home_dir()` (`crates/home`), `std::env::current_exe()` (`GlobalContext::cargo_exe`, `cargo fix`) | `unsupported::home_dir` returns `None` even when `$HOME` is set; `current_exe` returns `Err(Unsupported)` | `crates/home` checks `$HOME` and defaults to `"/"`; `from_current_exe` falls back to `"/bin/cargo"` | Return `$HOME` / `"/"` for `home_dir` and `/bin/<self>` for `current_exe` in `paths_sexos.rs` |
| **File modification times (`filetime`)** | `Metadata::modified()` (freshness fingerprints in `compiler/fingerprint`), `filetime::set_file_times` (tarball deterministic mtime) | Reading `Metadata::modified()` works where the SexOS volume stores seconds (`DiskFS` stores 1-second resolution; `0` if unrecorded). Setting mtime (`utimensat` / `File::set_times`) is `Unsupported` | `crates/sexos-filetime` reads `Metadata::modified()` and treats `Unsupported` on `set_file_times` as `Ok(())` (Cargo already treats `set_file_time_no_err` as best-effort) | Ensure DiskFS / Files `STAT` populates sub-second or monotonic mtime on writes; optional `SET_TIMES` op |
| **Advisory file locks (`flock`)** | `File::try_lock` / `lock` / `lock_shared` / `unlock` (`src/util/flock.rs` on `Cargo.lock`, `.cargo/.package-cache`, `target/.cargo-lock`) | `std::fs::File::lock*` returns `Unsupported` on Hermit | `src/util/flock.rs` uses an in-process no-op `mod imp` on `target_os = "hermit"` (single-instance Cargo works cleanly) | Optional advisory lock table in `sexfiles` if concurrent `cargo` runs share `/data/cargo` |
| **Temporary files (`tempfile`)** | `NamedTempFile`, `TempDir`, `TempPath::persist` (`write_atomic`, `cargo-argfile.*`) | Upstream `tempfile` compiles `file/imp/other.rs` on Hermit, returning `Err("operation not supported")` for every call at runtime! | Replaced via `[patch.crates-io] tempfile = { path = "crates/sexos-tempfile" }` using `OpenOptions::create_new` + `sex_std::fs::rename`, auto-creating `/tmp` | Covered once `std::fs::rename` works, though upstream `tempfile` still gates Hermit to `other.rs` unless patched |
| **Same-file identity (`same-file`)** | `same_file::is_same_file`, `Handle::from_path` (`walkdir` with `follow_links(true)`, `link_or_copy`) | Upstream `same-file` compiles `unknown.rs`, returning `Err` / `unreachable!()` at runtime! | Replaced via `[patch.crates-io] same-file = { path = "crates/sexos-same-file" }` using `sys_stat` `st_ino` + normalized path | Keep crate patch for `cargo` |
| **Jobserver (`jobserver`)** | `jobserver::Client::new` + `Client::configure(&mut Command)` (`ProcessBuilder`) | Upstream `jobserver` uses `wasm.rs` on Hermit where `Client::configure` panics with `unreachable!()`! | Skipped `c.configure(&mut command)` on `#[cfg(not(any(unix, windows)))]`; internal thread token pool still works | Cross-process jobserver unnecessary unless nested `cargo` -> `rustc` `-C codegen-units` token sharing is desired |

---

## 3. Child Process, Pipe, Command-Line & Capability Path Rules (`cargo` -> `rustc`)

`cargo` invokes `rustc` in four distinct patterns:
1. `rustc -vV` (captures stdout to parse host/commit/release)
2. `rustc - --crate-name ___ --print=file-names ...` (passes empty/small crate on stdin or `-`, captures stdout/stderr)
3. `rustc ... --error-format=json --json=diagnostic-rendered-ansi,artifacts,future-incompat` (streams JSON diagnostics line-by-line on **stderr** while reading **stdout** concurrently via `cargo_util::read2::read2`)
4. Custom `build.rs` build-script compilation and execution (captures `cargo::rustc-*` directives on stdout)

### What Already Works Today (`sex-std` + `patches/cargo-sexos/`)
- **Parent <-> child pipes**: `patches/rust-std/process_sexos.rs` + `crates/sex-std/src/process.rs` already support `Stdio::piped()` for stdin (4 KiB ring), stdout (32 KiB ring), and stderr (16 KiB ring) over `sexfiles` `console_relay` slots (`PIPE_SLOTS`), blocking writers when full so large JSON diagnostic streams do not drop bytes.
- **Concurrent stdout + stderr streaming (`read2`)**: `crates/cargo-util/src/read2.rs` now uses two scoped `std::thread::scope` reader threads + `mpsc::channel` on `not(any(unix, windows))` instead of `libc::poll` + `fcntl(O_NONBLOCK)`.

### Critical B1 / B3 Integration Items to Land in `sex-std` / `sexfiles`

1. **Command-line length limit (`sex_pdx::fs::ARGS_MAX = 256` bytes) vs `@argfile` grant parsing**:
   - Real `rustc` invocations from `cargo` are typically 600–3,000 bytes, exceeding `sex_pdx::fs::ARGS_MAX` (256 bytes), so `sys_process_spawn_with` returns `-E2BIG` (`-7`).
   - `cargo_util::ProcessBuilder` detects `E2BIG` (`command_line_too_big`) and automatically falls back to `build_command_with_argfile`, writing arguments to `cargo-argfile.*` and passing `@<path>` to `rustc`.
   - `sex_pdx::launch::args_allowed` treats every raw space-separated word starting with `@` as a capability grant. B6 writes the argfile in the child CWD, passes a relative `@basename`, and has `sex_std::args::join` quote only that relative response-file word during PREPARE. The child argument splitter removes the quotes for rustc. Current-image QEMU then launched the rustc compile child; no long-argv or grant-scanner change was needed.

2. **Separate per-program `/data/<name>` folders (`cargo` vs `rustc` vs linker)**:
   - `cargo` runs in `/data/cargo` (seen as `/`), while `rustc` runs in `/data/rustc`.
   - Current-image QEMU launched rustc for `tinydep`, but its private folder could not resolve `/bundle/vendor/tinydep-0.1.0/src/lib.rs`. B6 sets `SEXOS_SHARE_FOLDER=1` on Cargo's child commands to request B1's shared-folder launch. This needs B1's `std::process`/Files implementation and a newer image for a native build pass. Under the shared-folder mode, the rustc child also sees Cargo's `/sysroot`: the gate defaults to staging `target.json`, core, and compiler_builtins under `/data/cargo/sysroot`. `--sysroot-owner rustc` retains the previous private-folder probe on older images. A shared-folder `--reuse-staged` run requires a source disk carrying the gate's `cargo-stage.json` marker, so it cannot silently reuse the old private-folder sysroot.
   - When `rustc` spawns a standalone linker (`B5` `wild` / `lld`), `rustc` requires **child-to-child / grandchild execution** (`cargo` -> `rustc` -> `wild`), where `rustc` forwards its `@/data/cargo/...` grant via `SET_CWD` and arg grants.

3. **Environment block size (`sex_pdx::console_relay::ENV_BYTES = 4096` bytes)**:
   - `cargo` sets ~25 `CARGO_*` environment variables (`CARGO_PKG_*`, `CARGO_MANIFEST_DIR`, `CARGO_FEATURES_*`, `OUT_DIR`, `LD_LIBRARY_PATH`). For crates with many features (`CARGO_FEATURE_*`), the environment block can exceed **4 KiB**, returning `E2BIG`.
   - **Recommended B1 fix**: Raise `console_relay::ENV_BYTES` from `4096` to `32768` (32 KiB) or `65536` (64 KiB).

4. **Simultaneous pipe slots (`PIPE_SLOTS`)**:
   - `cargo -j N` spawns up to `N` concurrent `rustc` processes, each holding one `console_relay` pipe slot until `Child` is dropped. Default `PIPE_SLOTS` bounds `-j N` (use `-j 1` or `-j 2` until `PIPE_SLOTS` >= core count).
