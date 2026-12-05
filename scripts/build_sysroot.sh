#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds the SexOS sysroot: what a stock clang needs to compile and LINK finished
# SexOS programs from C and C++, so ordinary build systems (CMake, Meson, autotools)
# work unchanged, link checks included.
#
#   target/sexos-sysroot/
#     bin/x86_64-sexos-clang, x86_64-sexos-clang++   compilers (clang + config)
#     bin/x86_64-sexos-ld                            linker driver (ld.lld; loader-clean)
#     x86_64-sexos.cfg, x86_64-sexos++.cfg           clang configuration
#     include/            C headers: musl's shape; what sex-libc lacks is marked
#                         unavailable (scripts/sysroot_headers.py)
#     lib/sexos-libc-missing.txt   that list, header by header
#     include/c++/v1/     libc++ headers
#     lib/libc.a          C runtime: start code + sex-libc + Rust std (crates/sex-crt)
#     lib/libc++.a, libc++abi.a (with libunwind)     scripts/build_libcxx.sh
#     lib/libm.a, libpthread.a, libdl.a, librt.a     empty: all of it is in libc.a
#
# CMake: sdk/cmake/sexos-toolchain.cmake. Others: CC=.../bin/x86_64-sexos-clang
# CXX=.../bin/x86_64-sexos-clang++ AR=llvm-ar.
#
#   SEXOS_SYSROOT   output (default target/sexos-sysroot)
#   SEXOS_LIBCXX    libc++ install (default target/libcxx; built if missing)
#   SEXOS_CLANG     compiler the sysroot runs (scripts/sexos_clang.sh: clang-20 or newer
#                   by default, at least 19). Its path is written into bin/, so the
#                   compilers always match the libc++ headers built with them.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
OUT=${SEXOS_SYSROOT:-$ROOT/target/sexos-sysroot}
CXX=${SEXOS_LIBCXX:-$ROOT/target/libcxx}
source scripts/sexos_clang.sh

[[ -n ${SEXOS_LIBCXX:-} ]] || bash scripts/build_libcxx.sh  # no-op when up to date

# The C runtime: sex-std + sex-libc as one static archive, for the std target.
SRC=$(python3 scripts/sex_std_source.py | tail -1)
__CARGO_TESTS_ONLY_SRC_ROOT=$SRC RUSTFLAGS="-C relocation-model=pic" \
  cargo build --locked -Z build-std=std,panic_abort -Z build-std-features=compiler-builtins-mem \
  --manifest-path crates/sex-crt/Cargo.toml --target x86_64-sex-std.json --release

rm -rf "$OUT"
mkdir -p "$OUT/bin" "$OUT/lib" "$OUT/include"
cp sdk/sysroot/x86_64-sexos-clang sdk/sysroot/x86_64-sexos-clang++ sdk/sysroot/x86_64-sexos-ld \
  sdk/sysroot/x86_64-sexos-pkg-config "$OUT/bin/"
# The compilers are pinned to the clang that built libc++ (headers and compiler match).
sed -i.bak -e "s|@SEXOS_CLANG@|$SEXOS_CLANG|" "$OUT/bin/x86_64-sexos-clang" && rm "$OUT/bin/x86_64-sexos-clang.bak"
sed -i.bak -e "s|@SEXOS_CLANGXX@|$SEXOS_CLANGXX|" "$OUT/bin/x86_64-sexos-clang++" && rm "$OUT/bin/x86_64-sexos-clang++.bak"
for tool in ar ranlib nm objcopy strip; do   # llvm tools of the same release, if installed
  t=$(command -v "llvm-$tool-$SEXOS_CLANG_VERSION" || command -v "llvm-$tool" || true)
  [[ -n $t ]] && ln -sf "$t" "$OUT/bin/x86_64-sexos-$tool"
done
mkdir -p "$OUT/lib/pkgconfig" "$OUT/share/pkgconfig"
cp scripts/key_bytes.py "$OUT/bin/"
cp sdk/sysroot/x86_64-sexos.cfg sdk/sysroot/x86_64-sexos++.cfg "$OUT/"
cp -R "$CXX/include-c/." "$OUT/include/"
mkdir -p "$OUT/include/c++"
cp -R "$CXX/include/c++/v1" "$OUT/include/c++/"
cp target/x86_64-sex-std/release/libsex_crt.a "$OUT/lib/libc.a"
cp "$CXX/lib/libc++.a" "$CXX/lib/libc++abi.a" "$OUT/lib/"
for l in m pthread dl rt; do llvm-ar crs "$OUT/lib/lib$l.a"; done
# Headers say exactly what libc.a provides: the rest is marked unavailable, checked.
python3 scripts/sysroot_headers.py "$OUT"
# Meson cross file with this sysroot's absolute paths (sdk/meson/sexos-cross.ini is the template).
sed -e "s|@SYSROOT@|$OUT|g" sdk/meson/sexos-cross.ini > "$OUT/meson-cross.ini"
# Optional C/C++ libraries packaged into the sysroot (SEXOS_SYSROOT_PACKAGES="icu ...").
for pkg in ${SEXOS_SYSROOT_PACKAGES:-}; do
  bash "scripts/sysroot_packages/$pkg.sh" "$OUT"
done
echo "SexOS sysroot: $OUT"
