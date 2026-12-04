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
- `sdk/cmake/sexos-toolchain.cmake`: an ordinary CMake project configured with it builds
  static libraries for x86_64-sex-std.json (clang, musl headers, libc++, `__sexos__`
  defined). A small Rust launcher crate links them and starts `main` on sex-libc.
- `apps/cxxhello`: the pattern and the test. `build.rs` runs CMake on `cxx/` (a plain
  CMakeLists.txt), renames `main` to `sex_c_main` with llvm-objcopy, and links libc++.
  30 checks: exceptions across files, through destructors, rethrow, exception_ptr, through a
  future, four threads throwing at once, exceptions from the library (`at`, `stoi`,
  `variant`, `optional`, `function`), RTTI (`dynamic_cast`, `typeid`, `bad_cast`),
  iostreams, fstream, std::filesystem (including `remove_all`, which uses openat), threads,
  condition variables, thread_local, steady_clock.
- `scripts/program_std_gate.py` runs `cxxhello one two` twice in QEMU (CI "boot" job, step
  "Ordinary Rust and C programs").

No kernel, server or ABI change. The program store gains one 1.6 MB fixture.

## Proof

- Host: the same C++ sources built with the host compiler pass 30/30.
- Cross build: `cxxhello` links for x86_64-sex-std.json with a PT_GNU_EH_FRAME segment;
  `apps/cpp` (x86_64-sex-app.json, no exceptions) still links against the new archives.
- QEMU: the CI program gate (this PR's run).

## Next

S2 in the Sexport plan: SDL with gamepads for C++ games, then Vulkan graphics.
