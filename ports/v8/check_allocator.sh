#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Use V8 headers and a host library from the same sandbox-disabled V8 build.
set -eu
: "${V8_INCLUDE:?set to the directory containing v8.h}"
: "${V8_HOST_LIBRARY:?set to a matching shared V8 library or libnode}"
: "${SEXOS_LIBCXX:?set to the SexOS libc++ prefix}"
cxx=${CXX:-clang++}
host_cxx=${HOST_CXX:-$cxx}
source_dir=$(cd "$(dirname "$0")" && pwd)
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT

"$host_cxx" -std=c++20 -O2 -fno-rtti -I "$V8_INCLUDE" \
  "$source_dir/allocator_probe.cc" "$V8_HOST_LIBRARY" -o "$out/allocator"
"$out/allocator"
echo 'PASS: host jitless V8 ArrayBuffer'

"$cxx" --target=x86_64-unknown-none-elf -std=c++20 -D_GNU_SOURCE \
  -O2 -ffreestanding -fPIC -fno-exceptions -fno-rtti -fno-stack-protector \
  -mno-red-zone -msse2 -mno-avx -nostdinc -nostdinc++ \
  -isystem "$SEXOS_LIBCXX/include/c++/v1" \
  -isystem "$("$cxx" -print-resource-dir)/include" \
  -isystem "${MUSL_INCLUDE:-$SEXOS_LIBCXX/include-c}" -I "$V8_INCLUDE" \
  -c "$source_dir/allocator_probe.cc" -o "$out/allocator.o"
echo 'PASS: SexOS x86-64 freestanding embedder object'
