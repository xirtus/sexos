#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# ICU 74.2 (Unicode license) as static libraries in the SexOS sysroot, for WebKit,
# Qt-free text stacks and anything else that uses ICU. Run by scripts/build_sysroot.sh
# when SEXOS_SYSROOT_PACKAGES contains "icu", or by hand:
#
#   scripts/sysroot_packages/icu.sh SYSROOT
#
# ICU cross-builds in two steps: a build for this machine first (its tools make the
# data), then the SexOS one against it. Data is linked in (--with-data-packaging=static),
# so a program needs no data file. Headers, libicu*.a and icu-*.pc land inside the
# sysroot, because CMAKE_SYSROOT hides every other prefix. The result is cached in
# target/sysroot-packages/icu-<version>, keyed by this script.
set -euo pipefail
SYSROOT=$(cd "$1" && pwd)
cd "$(dirname "$0")/../.."
ROOT=$PWD
VERSION=74.2
TAG=release-${VERSION//./-}
WORK=$ROOT/target/sysroot-packages/icu-$VERSION
STAMP=$( { cat "$0"; cat "$SYSROOT/lib/build-stamp" 2>/dev/null || true; } | { sha256sum 2>/dev/null || shasum -a 256; })
STAMP=${STAMP%% *}
JOBS=$(getconf _NPROCESSORS_ONLN 2>/dev/null || sysctl -n hw.ncpu)

if [[ "$(cat "$WORK/install/stamp" 2>/dev/null)" != "$STAMP" ]]; then
  rm -rf "$WORK" && mkdir -p "$WORK"
  url=https://github.com/unicode-org/icu/releases/download/$TAG/icu4c-${VERSION//./_}-src.tgz
  curl -fsSL --retry 4 "$url" -o "$WORK/icu.tgz"
  tar -xzf "$WORK/icu.tgz" -C "$WORK"
  src=$WORK/icu/source
  # 1. This machine: only the tools and data the cross build needs.
  mkdir -p "$WORK/host" && (cd "$WORK/host" &&
    CC=${HOST_CC:-cc} CXX=${HOST_CXX:-c++} "$src/configure" --disable-tests --disable-samples --disable-extras \
      --disable-icuio --disable-layoutex >/dev/null &&
    make -j"$JOBS" >/dev/null)
  # 2. SexOS: static, data inside, no dynamic loading.
  mkdir -p "$WORK/sexos" && (cd "$WORK/sexos" &&
    CC=$SYSROOT/bin/x86_64-sexos-clang CXX=$SYSROOT/bin/x86_64-sexos-clang++ \
    AR=$SYSROOT/bin/x86_64-sexos-ar RANLIB=$SYSROOT/bin/x86_64-sexos-ranlib \
    CFLAGS="-O2" CXXFLAGS="-O2 -std=c++17" \
    "$src/configure" --host=x86_64-unknown-linux-gnu --with-cross-build="$WORK/host" \
      --prefix=/ --enable-static --disable-shared --disable-tools --disable-tests \
      --disable-samples --disable-extras --disable-dyload --disable-icuio --disable-layoutex \
      --with-data-packaging=static >/dev/null &&
    make -j"$JOBS" >/dev/null &&
    make install DESTDIR="$WORK/install" >/dev/null)
  echo "$STAMP" > "$WORK/install/stamp"
fi

cp -R "$WORK/install/include/unicode" "$SYSROOT/include/"
cp "$WORK"/install/lib/libicu*.a "$SYSROOT/lib/"
mkdir -p "$SYSROOT/lib/pkgconfig"
for pc in "$WORK"/install/lib/pkgconfig/icu-*.pc; do
  # prefix=/ inside the sysroot: x86_64-sexos-pkg-config adds the sysroot in front.
  sed -e 's|^prefix *=.*|prefix=|' "$pc" > "$SYSROOT/lib/pkgconfig/$(basename "$pc")"
done
echo "ICU $VERSION in the sysroot: $(ls "$SYSROOT"/lib/libicu*.a | wc -l) libraries"
