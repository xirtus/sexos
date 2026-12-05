#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds LLVM's C++ runtime (libc++, libc++abi and libunwind, Apache-2.0 with LLVM
# exception) as static archives for SexOS programs, over musl's headers and
# crates/sex-libc. The same archives serve both program targets: x86_64-sex-app.json
# (no_std windows such as apps/cpp) and ordinary programs through the SexOS sysroot
# (scripts/build_sysroot.sh, sdk/cmake/sexos-toolchain.cmake).
#
# Exceptions and RTTI are on: games, DXVK and most C++ libraries throw. Code built
# with -fno-exceptions (V8, Chromium) still links against these archives. libunwind
# is folded into libc++abi.a, so a program links `-lc++ -lc++abi` and nothing else;
# it finds each program's .eh_frame through sex-libc's dl_iterate_phdr. fstream and
# std::filesystem are built and work in ordinary programs (x86_64-sex-std.json), whose
# POSIX layer in sex-libc reaches the files of the program's own grants; a no_std
# window program simply never links them. No random device: entropy comes from grants.
#
# C++ is for programs outside the core system, each sandboxed in its own run: ported
# engines (V8), games, DXVK, Mesa (docs/DESIGN_GUARDRAILS.md section 7). SexOS itself,
# its servers and its SDK stay Rust.
#
# Output: target/libcxx/lib/libc++.a, libc++abi.a (with libunwind) and
# target/libcxx/include/c++/v1. Programs find them through SEXOS_LIBCXX (default:
# that directory).
#
#   MUSL_INCLUDE   musl's include directory (default: found below)
#   LLVM_SRC       an llvm-project checkout (default: cloned at LLVM_TAG, runtimes only)
#   LLVM_TAG       the LLVM release (default llvmorg-18.1.8); with SEXOS_LIBCXX and
#                  SEXOS_CLANG/SEXOS_CLANGXX a second, newer C++ runtime can sit beside
#                  the default one (WebKit needs libc++ 20 and clang 20)
#   SEXOS_LIBCXX   where to install (default target/libcxx)
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
LLVM_TAG=${LLVM_TAG:-llvmorg-18.1.8}
OUT=${SEXOS_LIBCXX:-$ROOT/target/libcxx}
WORK=$OUT/work
# An install from this exact script is reused; any other (an older script's, restored
# from a cache) is rebuilt, so no program links a libc++ built with other options.
STAMP=$(sha256sum "$0" 2>/dev/null || shasum -a 256 "$0")
STAMP=${STAMP%% *}-$LLVM_TAG
if [[ -f $OUT/lib/libc++abi.a && "$(cat "$OUT/lib/build-stamp" 2>/dev/null)" == "$STAMP" ]]; then
  echo "libc++ for SexOS programs is up to date: $OUT/lib"
  exit 0
fi
mkdir -p "$WORK"

if [[ -z "${MUSL_INCLUDE:-}" ]]; then
  for d in /usr/lib/musl/include /usr/include/x86_64-linux-musl /usr/local/musl/include; do
    [[ -f $d/stdio.h ]] && MUSL_INCLUDE=$d && break
  done
fi
[[ -f "${MUSL_INCLUDE:-}/stdio.h" ]] || { echo "musl headers not found; set MUSL_INCLUDE" >&2; exit 1; }

LLVM_SRC=${LLVM_SRC:-$WORK/llvm-project}
if [[ ! -d $LLVM_SRC/runtimes ]]; then
  rm -rf "$LLVM_SRC"
  git clone -q --depth=1 --filter=blob:none --sparse --branch "$LLVM_TAG" https://github.com/llvm/llvm-project.git "$LLVM_SRC"
  git -C "$LLVM_SRC" sparse-checkout set libcxx libcxxabi libunwind runtimes cmake llvm/cmake llvm/utils/llvm-lit
fi

# musl's headers as-is: programs on this target have x87 and SSE.
INC=$OUT/include-c
rm -rf "$INC" && mkdir -p "$INC"
cp -rL "$MUSL_INCLUDE"/. "$INC"/ && chmod -R u+w "$INC"

# SEXOS_CLANG / SEXOS_CLANGXX choose the compiler (as the sysroot wrappers do): a
# newer libc++ (LLVM_TAG) needs a clang at least as new.
CLANG=${SEXOS_CLANG:-clang}
CLANGXX=${SEXOS_CLANGXX:-clang++}
RES=$("$CLANG" -print-resource-dir)/include
FLAGS="--target=x86_64-unknown-none-elf -nostdinc -isystem $RES -isystem $INC \
 -fPIC -mno-red-zone -fno-stack-protector -ffunction-sections -fdata-sections -D_GNU_SOURCE"

BUILD=$WORK/build
rm -rf "$BUILD"
cmake -G Ninja -S "$LLVM_SRC/runtimes" -B "$BUILD" \
  -DLLVM_ENABLE_RUNTIMES="libunwind;libcxx;libcxxabi" -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_C_COMPILER="$CLANG" -DCMAKE_CXX_COMPILER="$CLANGXX" \
  -DCMAKE_SYSTEM_NAME=Generic -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY \
  -DCMAKE_C_FLAGS="$FLAGS" -DCMAKE_CXX_FLAGS="$FLAGS" -DCMAKE_INSTALL_PREFIX="$OUT" \
  -DLIBCXX_ENABLE_SHARED=OFF -DLIBCXXABI_ENABLE_SHARED=OFF -DLIBCXX_HAS_MUSL_LIBC=ON \
  -DLIBCXX_ENABLE_EXCEPTIONS=ON -DLIBCXXABI_ENABLE_EXCEPTIONS=ON -DLIBCXX_ENABLE_RTTI=ON \
  -DLIBCXX_ENABLE_FILESYSTEM=ON -DLIBCXX_ENABLE_RANDOM_DEVICE=OFF \
  -DLIBCXX_ENABLE_TIME_ZONE_DATABASE=OFF \
  -DLIBCXX_HAS_PTHREAD_API=ON -DLIBCXXABI_HAS_PTHREAD_API=ON \
  -DLIBCXX_INCLUDE_TESTS=OFF -DLIBCXX_INCLUDE_BENCHMARKS=OFF -DLIBCXXABI_INCLUDE_TESTS=OFF \
  -DLIBUNWIND_ENABLE_SHARED=OFF -DLIBUNWIND_ENABLE_THREADS=ON -DLIBUNWIND_INCLUDE_TESTS=OFF \
  -DLIBUNWIND_IS_BAREMETAL=OFF -DLIBUNWIND_USE_COMPILER_RT=OFF \
  -DLIBCXXABI_USE_LLVM_UNWINDER=ON -DLIBCXXABI_ENABLE_STATIC_UNWINDER=ON \
  -DLIBCXXABI_STATICALLY_LINK_UNWINDER_IN_STATIC_LIBRARY=ON \
  -DLIBCXX_CXX_ABI=libcxxabi -DLIBCXX_ENABLE_STATIC_ABI_LIBRARY=ON \
  -DLIBUNWIND_SHARED_OUTPUT_NAME=unwind-shared -DLIBCXX_SHARED_OUTPUT_NAME=c++-shared \
  -DLIBCXXABI_SHARED_OUTPUT_NAME=c++abi-shared
ninja -C "$BUILD" install-unwind install-cxx install-cxxabi
echo "$STAMP" > "$OUT/lib/build-stamp"
echo "libc++ for SexOS programs: $OUT/lib"
