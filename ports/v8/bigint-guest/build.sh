#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -eu
cd "$(dirname "$0")"
here=$PWD
root=$(cd ../../.. && pwd)
: "${SEXOS_LIBCXX:?set to the SexOS libc++ prefix}"
: "${MUSL_INCLUDE:?set to the target C headers}"
out=${CARGO_TARGET_DIR:-$here/target}
mkdir -p "$out"
out=$(cd "$out" && pwd)
cxx=${CXX:-clang++}
for src in "$here/../upstream/src/bigint/bitwise.cc" "$here/probe.cc"; do
  "$cxx" --target=x86_64-unknown-none-elf -std=c++20 -D_GNU_SOURCE -O2 \
    -ffreestanding -fPIC -fno-exceptions -fno-rtti -fno-stack-protector \
    -mno-red-zone -msse2 -mno-avx -ffunction-sections -fdata-sections \
    -nostdinc -nostdinc++ -isystem "$SEXOS_LIBCXX/include/c++/v1" \
    -isystem "$("$cxx" -print-resource-dir)/include" -isystem "$MUSL_INCLUDE" \
    -I "$here/../upstream" -c "$src" -o "$out/$(basename "$src" .cc).o"
done
V8_OBJECT_DIR="$out" RUSTFLAGS="-C relocation-model=pic" CARGO_TARGET_DIR="$out" cargo build --locked -Z build-std=core,compiler_builtins \
  -Z build-std-features=compiler-builtins-mem --target "$root/x86_64-sex-app.json" \
  --release
python3 "$root/scripts/key_bytes.py" "$out/x86_64-sex-app/release/v8bigint"
