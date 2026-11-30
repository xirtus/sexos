# Native rustc: loading procedural macros on SexOS (for B3)

Branch `claude/project-thread-3813fb` (PR #959). Nothing here is proven with a real
rustc yet; what the QEMU gate proves is at the end.

## 1. The loader: patch `libloading`, change no rustc source

rustc loads dylibs only through the `libloading` crate
(`rustc_metadata/src/creader.rs`: `load_dylib` / `load_symbol_from_dylib`, used by
`dlsym_proc_macros`; `rustc_interface/src/util.rs` for a code generator given as a
dylib). crates.io's libloading has only `cfg(unix)` and `cfg(windows)` halves, so on
`target_os = "hermit"` there is no `Library` type. That is the missing piece.

`crates/sex-libloading` is a package named `libloading`, version 0.8.9, with the same
API over `sex_std::dl`. In the rustc workspace `Cargo.toml`:

```toml
[patch.crates-io]
libloading = { path = "<sexos>/crates/sex-libloading" }
```

If rustc's lock pins another 0.8.x, set `version` in
`crates/sex-libloading/Cargo.toml` to that number (the API is the same across 0.8).
It has: `Library::new`, `Library::get::<T>(b"name")` (NUL after the name optional),
`Library::close`, `Symbol` (Deref, `into_raw`, `try_as_raw_ptr`, `lift_option`),
`Error` (Display, Debug, std Error), `library_filename`, and `os::unix::{Library,
Symbol, RTLD_*}`. `std::mem::forget(lib)`, which rustc does, keeps the library for the
whole run. The shim depends on `sex-std` by path, the same crate the rustc program
already links for its `sys_*` calls: keep it ONE copy (same path) so there is one
library table.

Reading crate metadata out of a `.so` is not loading: rustc does that with the
`object` crate plus a file map (use `crates/sex-memmap2` for `memmap2` the same way).

## 2. The target rustc compiles for

rustc refuses to build a `proc-macro` crate unless the target says
`"dynamic-linking": true`, and `sex_std::dl` refuses a shared object whose
thread-locals use the static models (local-exec / initial-exec). So native rustc's
SexOS target must carry what `x86_64-sex-std-so.json` has over `x86_64-sex-std.json`:

```json
"dynamic-linking": true,
"tls-model": "global-dynamic",
"relocation-model": "pic"
```

`dll-prefix` "lib" and `dll-suffix` ".so" are the defaults; leave them. `os` stays
"hermit", `panic-strategy` "abort". One target for both programs and macros is the
simple route: for a program the linker relaxes general-dynamic thread-locals to
local-exec at link time (lld does; check that Wild does, else link programs with
`-Z tls-model=local-exec` and only host units with the setting above).

## 3. How a macro's `.so` must be linked

- `-shared`, never `-pie` (`scripts/sexos_build_trace.sh` adds `-C link-arg=-pie` to
  everything today; do not use it for `proc-macro`/`cdylib` units).
- std linked in statically. Cargo passes `-C prefer-dynamic` for host units; with no
  `libstd-*.so` in the sysroot rustc falls back to the rlib, which is what we want.
  Do not ship a std dylib in the SexOS sysroot.
- No `DT_NEEDED` entries (nothing is searched for on disk; a needed library must
  already be open or the load fails naming it).
- Undefined symbols are fine if they are: any `sys_*` call of std (found in the
  running rustc's sex-std automatically), `memcpy`/`memmove`/`memset`/`memcmp`/`bcmp`,
  `__tls_get_addr`, `main`, or a name given with `sex_std::dl::provide(name, addr)`.
  Anything else fails the load with `undefined symbol NAME`.
- No relocations into code (no text relocations): everything `-fPIC`/`pic`.

## 4. What to expect at run time

- Serial log per load: `[std.dl.loaded] name=... bytes=... code_pages=N tls=N constructors=N`.
- Errors come back through `libloading::Error` as text: `undefined symbol X`,
  `needs libY.so, which is not open`, `thread-locals in the static model`, or
  `the kernel refused ... at offset N` (the code holds a WRPKRU/XRSTOR byte pattern;
  the kernel will not make such a page executable. Tell me the crate if this happens
  on real code, since it can occur by chance inside an immediate).
- `panic = abort`: a macro that panics ends the compiler with the panic message
  rather than a diagnostic. Unwinding across the boundary is not there.
- The file is read whole into the heap (no demand paging); a 5 MB macro costs 5 MB
  plus its std's thread-local block per thread that calls it.
- 16+ threads, file locks, pipes to children, `@file` arguments: see the ledgers
  `docs/handoff/ledger/2026-11-30-std-*.md`.

## 5. What is proven, what is not

Proven by `scripts/program_std_gate.py` once PR #959's checks pass: a C shared object
loaded from a file through both `sex_std::dl` and this `libloading` API, with
imports from the program, thread-locals on two threads, constructor, destructor,
sealing, refusals. Checked on the build machine only: a Rust `cdylib` with its own
std for `x86_64-sex-std-so.json` builds, and its imports all resolve against the
table. Not yet run on SexOS: a Rust-built `.so`, and a real proc macro. The first
real macro load is the test; send me the serial lines if it fails.
