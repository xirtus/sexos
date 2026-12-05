# One C/C++ sysroot for every port: clang 20, libc++ 20, more of the C library (2026-12-05)

Mega wave lane L05. WebKit, Mesa NVK, ICU, CPython and later ports build against one
sysroot instead of each port thread patching `sex-libc`. Interface: `docs/sdk/C_CXX_TOOLCHAIN.md`.

- Compiler: `scripts/sexos_clang.sh` picks one clang for libc++ and the sysroot (newest
  of clang-21/20/19, then Homebrew llvm; 19+ required). The sysroot's
  `x86_64-sexos-clang(++)` have that path written in, and `target/libcxx/bin/clang(++)`
  link to it, so headers and compiler always match. CI installs `clang-20 lld-20 llvm-20`.
- libc++ 20.1.8 (`LLVM_TAG`, was 18.1.8): libunwind, libc++abi, libc++. LLVM 20 needed
  `*_SHARED_OUTPUT_NAME` (two rules made `libunwind.a`) and LLVM libc's shared float
  parser in the sparse checkout (`libc/`), which was the "libc++abi step failed" the
  WebKit thread hit. `std::atomic_ref` and `std::format` now work (WebKit main needs them).
- C library (`crates/sex-libc`): 994 -> 674 functions the headers declare but libc lacks.
  New: `string_ext` (strncat, stpcpy, strlcpy/strlcat, memmem, memrchr, strsep,
  strverscmp, basename/dirname, ...), `stdlib_ext` (getopt/getopt_long, random,
  drand48 family, qsort_r, strtoimax), `pthread_ext` (barriers, spinlocks, unnamed
  semaphores, timed mutex/rwlock, attribute getters, CPU sets, recorded signal handlers
  and masks: never delivered), `math_ext` (fenv on MXCSR + x87, nearbyint, remquo,
  sincos, ilogb, exp10, Bessel), `misc_ext` (bzero/ffs/index, wctype, C11 threads),
  `posix_ext` (mincore, getrusage/getrlimit, user record and uname, readv/writev,
  getline, asprintf, err/warn, scandir, mkdtemp), `mem` (memalign, valloc,
  malloc_usable_size, reallocarray), `pthread_getattr_np` with the worker's real stack
  (`sex_app::thread::JoinHandle::stack`). Users: one fixed ordinary id (1000), never 0.
- Build systems: Meson cross file (`sdk/meson/sexos-cross.ini` -> `<sysroot>/meson-cross.ini`),
  `x86_64-sexos-pkg-config` (sysroot-only, static), LLVM binutils links, optional
  packages `scripts/sysroot_packages/<name>.sh` (`SEXOS_SYSROOT_PACKAGES="icu"`: ICU 74.2 static).
- CI: `.github/workflows/sysroot.yml` (not in the merge gate) builds the sysroot with
  ICU, links apps/cxxhello (CMake) and sdk/meson/smoke (Meson + ICU via pkg-config), and
  uploads `sexos-sysroot`. `scripts/program_std_gate.py` runs cxxhello on SexOS with 12
  more checks (44).
- Known gaps: `long double` is x87 80-bit in the headers but sex-libc's `*l` maths take
  `double` (wrong ABI for those calls); `errno` is one per program, not per thread;
  no `pipe`, `epoll`, `eventfd`, `regex.h`, `strptime`; JavaScriptCore's signal-based
  thread suspension needs a SexOS path. List: `<sysroot>/lib/sexos-libc-missing.txt`.

Follow-up in the same PR: sex-libc now defines the signal-mask and scheduling
calls itself, so crates/sex-sdl/c/SDL_sexosstubs.c is gone (it clashed at link
time in sdltest), and the native LLVM glue (scripts/selfbuild/llvm-sexos-host)
no longer defines logb, feclearexcept, fetestexcept, gethostname, getsid and
strsignal.
