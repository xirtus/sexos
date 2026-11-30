# dlopen/dlsym for std programs (self-build path B, B2)

Date: 2026-11-30. Branch `claude/project-thread-3813fb`, PR #959.

`sex_std::dl` loads a position-independent ELF shared object into the running program:
what rustc needs for procedural macros. No kernel change: it uses the approved code
call (`sex_pdx::program_code`, syscall 82) the JIT uses.

## How it works

* `crates/sex-std/src/elf_so.rs` reads the object (host-tested, never panics on broken
  files): `PT_LOAD`, `PT_DYNAMIC`, `PT_TLS`; `RELA` and `RELR`; `DT_HASH` or `DT_GNU_HASH`.
* `crates/sex-std/src/dl.rs` copies the segments into page-aligned heap pages, works out
  every relocation, writes them, then seals the code pages. Pages are never writable and
  executable at once; a relocation aimed at code, a W+X segment, text relocations and
  code sharing a page with data are refused. The kernel's seal refuses code holding
  WRPKRU/XRSTOR bytes; the error gives the offset (link again in another section order,
  as the build does for programs).
* Imports resolve by name from: every `#[no_mangle]` function of sex-std (a table
  build.rs writes, so a shared object with its own statically linked std finds its
  `sys_*` calls), `memcpy` and friends, what the program gave with `dl::provide`, and
  libraries opened earlier. Nothing is searched on disk; `DT_NEEDED` must be open already.
* Thread-local storage: general-dynamic only (`__tls_get_addr`, `DTPMOD64`/`DTPOFF64`),
  one block per thread per library, made on first touch. Static TLS (`TPOFF64`,
  `DF_STATIC_TLS`) is refused by name.
* `DT_INIT`/`DT_INIT_ARRAY` run after sealing; destructors at the last close.
* C: `dlopen`, `dlsym`, `dlclose`, `dlerror` in sex-libc over `sys_sexos_dl*`.

## For the rustc port (B3)

* Build proc macros as shared objects with `-Z tls-model=global-dynamic` (std rebuilt the
  same way, since the std target's default is local-exec) and std linked in statically;
  undefined `sys_*` symbols are expected and resolve at load.
* Load with `sex_std::dl::Library::open(path)` and `lib.get("__rustc_proc_macro_decls_...")`,
  or the C calls.
* A library is the program's own code with the program's own rights.

## Proof

`scripts/program_std_gate.py`: stdhello writes `libdltest.so` (apps/stdhello/dl/dltest.c,
built by clang and rust-lld in build.rs) into its folder, is refused while an import is
missing, then loads it: calls, a constructor that calls back, relocated data, imports
from the program and from sex-std (`sys_write` output in the record), thread-local
variables on two threads, the destructor at the last close, broken files refused; the
serial record shows the sealed code pages. chello: `dlopen` of a missing library and
`dlerror`. Host: `cargo test -p sex-std elf_so`.

## A Rust library with its own std

`x86_64-sex-std-so.json` is the std target for shared objects (`dynamic-linking`, TLS
model global-dynamic). A `cdylib` built with it:

```
export __CARGO_TESTS_ONLY_SRC_ROOT="$(python3 scripts/sex_std_source.py)"
RUSTFLAGS="-C relocation-model=pic" cargo build -Z build-std=std,panic_abort \
  -Z build-std-features=compiler-builtins-mem --target x86_64-sex-std-so.json --release
```

links (std inside, 93 KiB for a HashMap + println + thread_local test), and its dynamic
table reads cleanly in the host test (`SEX_DL_SO=path cargo test -p sex-std elf_so`):
only RELATIVE, JUMP_SLOT and DTPMOD64 relocations; imports are `sys_*`, `__tls_get_addr`
and `main` (std's start code names the program's entry; the loader hands it the
program's own). Not yet run on SexOS: that needs a build stage for the second std
(`scripts/sexos_build_trace.sh` adds `-C link-arg=-pie` to every stage, which a shared
object cannot take) and is the next step after this PR.

## libloading API (same day)

`crates/sex-libloading`: a package named `libloading` 0.8.9 over `sex_std::dl`, for
`[patch.crates-io]`, so rustc's dylib loading (procedural macros) builds for SexOS
with no source change. stdhello's dlopen check now also loads the test library
through it. Wiring note for the native rustc port:
`docs/handoff/2026-11-30-rustc-proc-macro-loading-on-sexos.md`.

## The shims on every system (same day)

`crates/sex-libloading`, `crates/sex-memmap2` and the new `crates/sex-memmap2-0.2`
(same source, for lock files that pin memmap2 0.2, as rustc's does) re-export the
real crates.io crate on every target but SexOS, so one `[patch.crates-io]` serves a
workspace that also builds on the Mac. Versions 0.8.900 / 0.9.900 / 0.2.900 sit above
every real release so the patch always applies and never resolves to itself.

## First gate run (same day)

- The "broken library" check cut the test library in half, which left every loaded
  segment whole (the second half was symbols and section headers), so it loaded. It
  now cuts inside the program headers; the host test asserts that cut is refused.
- The lock-across-programs check read the holder's mark between its creation and its
  contents. The holder now writes the mark elsewhere and renames it, and holds the
  lock until the starter makes a release mark: no timing in the check.
- A failed stdhello check and its detail go to the serial record
  (`[stdhello.failed]`, `[stdhello.detail]`), and both gates print them.

## The native LLVM tools' stand-ins (same day)

`scripts/selfbuild/llvm-sexos-host` (path B7) carried do-nothing `dlopen`, `dlsym`,
`dlclose`, `dlerror`, `flock`, `utimes`, `futimens`, `utimensat` and its own
`realpath`. sex-libc now has the real ones, so the link had each twice. The nine
stand-ins are removed; clang and llvm-ar get sex-libc's (real locks, real file
times, a loader that works).
