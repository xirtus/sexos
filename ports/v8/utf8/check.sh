#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
set -eu
cd "$(dirname "$0")"
out=${1:?pass an output directory}
mkdir -p "$out"
cxx=${CXX:-clang++}
"$cxx" -std=c++20 -O2 entry.cc probe.cc -o "$out/host-utf8"
"$out/host-utf8"
for unit in entry probe; do
  "$cxx" --target=x86_64-unknown-none-elf -std=c++20 -O2 -ffreestanding \
    -fPIC -fno-exceptions -fno-rtti -fno-stack-protector -mno-red-zone \
    -DSEXOS_GUEST -c "$unit.cc" -o "$out/$unit.o"
done
ld.lld -pie --no-dynamic-linker --no-undefined -e _start \
  "$out/entry.o" "$out/probe.o" -o "$out/v8utf8"
echo "PASS host decoder vectors and linked SexOS ELF $out/v8utf8"
