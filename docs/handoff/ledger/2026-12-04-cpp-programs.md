# C++ programs on SexOS: exceptions, RTTI, libunwind and a CMake toolchain

Stage S1 of the Sexport plan (recomp game launcher). Andreas decided on 2026-12-04 that C++
is allowed in sandboxed programs outside the core system (games, DXVK, Mesa, ported
engines); the core stays Rust. Written down as `docs/DESIGN_GUARDRAILS.md` section 7.

## What changed

- `scripts/build_libcxx.sh` now builds libunwind too and turns exceptions, RTTI, fstream and
  std::filesystem on. libunwind is folded into `libc++abi.a`, so programs still link
  `-lc++ -lc++abi`. Code built with `-fno-exceptions` (apps/cpp, V8) links unchanged. The CI
  cache key follows the script, so CI rebuilds it once.
- `crates/sex-libc`: `dl_iterate_phdr` (one entry, the program's own image found through
  `__ehdr_start`, which is how libunwind finds `.eh_frame_hdr`), `dladdr` (always "not
  found"), XSI `strerror_r`, wide streams (`fputwc`/`putwc`/`fgetwc`/`getwc`/`ungetwc`,
  UTF-8), `fdopendir`/`dirfd`, and `openat`/`unlinkat`/`mkdirat`/`fstatat`. A descriptor
  opened with O_DIRECTORY remembers its path and `*at` calls join to it, because SexOS
  paths are names, not inodes.
- The SexOS sysroot (`scripts/build_sysroot.sh` -> `target/sexos-sysroot`): stock clang
  compiles and LINKS finished SexOS programs, so ordinary build systems (CMake, Meson,
  autotools) work unchanged, configure-time link checks included.
  - `crates/sex-crt` -> `lib/libc.a`: sex-std's start code, sex-libc and Rust std as one
    archive. Programs link with `--wrap=main`: std's start calls `__wrap_main`, which hands
    the program's `main` to `sex_libc::posix::run` (environ, static constructors, exit).
  - `sdk/sysroot/x86_64-sexos.cfg` / `x86_64-sexos++.cfg` (clang config) and the wrappers
    `x86_64-sexos-clang`/`-clang++`: target, code rules (PIC, SSE2, no AVX, no red zone),
    headers after clang's own, and `-ccc-gcc-name x86_64-sexos-ld` so clang's link step
    runs our driver instead of a host gcc.
  - `sdk/sysroot/x86_64-sexos-ld`: turns gcc-style link arguments into one ld.lld run
    (static PIE, `.eh_frame_hdr`, runtime group `-lc++ -lc++abi -lc`), refuses `-shared`,
    and relinks with shuffled sections (seeds 1..512) until the code is loader-clean
    (key_bytes.py). Falls back to rustup's rust-lld on macOS.
  - `sdk/cmake/sexos-toolchain.cmake` points CMake at the sysroot compilers.
  - Headers say exactly what sex-libc provides: `scripts/sysroot_headers.py` reads the
    defined symbols of the sysroot's `libc.a`, finds every function musl's headers declare
    (clang's AST, not regexes) and marks the missing ones
    `__attribute__((unavailable("not in SexOS's C library (sex-libc) yet")))`, so a call
    to `fork` fails at compile time with that message instead of at link time. About
    1,000 declarations in 103 headers; the list per header is
    `lib/sexos-libc-missing.txt`. It runs on every sysroot build (they cannot drift) and
    checks that each standalone C header still compiles and that every libc++ header
    compiles together (C++17/20/23).
  - That check found what libc++ calls inline and sex-libc lacked; `crates/sex-libc/src/wide.rs`
    adds them: `div`/`ldiv`/`lldiv`/`imaxdiv`, `isascii`/`toascii`, `btowc`/`wctob`,
    `wcsstr`/`wcspbrk`/`wcsspn`/`wcscspn`, `wmemcmp`/`wmemcpy`/`wmemmove`/`wmemset`,
    `wcstoll`/`wcstoull`/`wcstoul`/`wcstof`, and `strtold`/`wcstold` (parsed as double,
    returned on the x87 stack as `long double` requires).
- New image-build action `sysroot_program` (both builders run
  `scripts/build_sysroot_program.sh`): an ordinary CMake project becomes a program.
- `apps/cxxhello`: a plain CMakeLists.txt (`add_executable`, plus two configure-time link
  checks). 32 checks: exceptions across files, through destructors, rethrow, exception_ptr,
  through a future, four threads throwing at once, exceptions from the library (`at`,
  `stoi`, `variant`, `optional`, `function`), RTTI (`dynamic_cast`, `typeid`, `bad_cast`),
  iostreams, fstream, std::filesystem (including `remove_all`, which uses openat),
  threads, condition variables, thread_local, steady_clock, `long double` and wide
  number parsing.
- `scripts/program_std_gate.py` runs `cxxhello one two` twice in QEMU (CI "boot" job, step
  "Ordinary Rust and C programs").

No kernel, server or ABI change. The program store gains one 1.6 MB fixture.

## Proof

- Host: the same C++ sources built with the host compiler pass 32/32.
- Cross build: `cxxhello` links through the sysroot with a PT_GNU_EH_FRAME segment,
  entry `_start`, loader-clean; a C program calling `fork` fails to compile with the unavailable message;
  `apps/cpp` (x86_64-sex-app.json, no exceptions) still links against the new archives.
  sexbuild's host tests pass.
- QEMU: the CI program gate (this PR's run).

## Next

- Real folder handles in the file service, replacing the path-remembering `openat`
  (thread "Give programs real folder handles").
- S2 in the Sexport plan: SDL with gamepads for C++ games, then Vulkan graphics.
