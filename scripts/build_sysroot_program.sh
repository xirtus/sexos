#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds a C/C++ program for the image from an ordinary CMake project, with the SexOS
# sysroot (scripts/build_sysroot.sh) and sdk/cmake/sexos-toolchain.cmake. Both image
# builders run it for `action = "sysroot_program"` stages.
#
#   build_sysroot_program.sh PROJECT_DIR TARGET_NAME DEST
#
# The linker driver already makes the program loader-clean (key bytes), so DEST is
# ready to load.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
project=$1 name=$2 dest=$3
command -v cmake >/dev/null || { echo "[FAIL] cmake is needed to build $project (C/C++ programs)"; exit 1; }
# The sysroot follows the tree (sex-libc, sex-std): cargo rebuilds only what changed.
bash scripts/build_sysroot.sh
build=target/sysroot-programs/$name
gen=(); command -v ninja >/dev/null && gen=(-G Ninja)
if ! cmake -S "$project" -B "$build" "${gen[@]}" -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_TOOLCHAIN_FILE="$ROOT/sdk/cmake/sexos-toolchain.cmake"; then
  # Say why a configure check failed: the compiler and linker output CMake kept.
  for log in "$build/CMakeFiles/CMakeConfigureLog.yaml" "$build/CMakeFiles/CMakeError.log"; do
    [[ -f $log ]] && tail -n 150 "$log"
  done
  exit 1
fi
cmake --build "$build" --target "$name"
python3 scripts/key_bytes.py "$build/$name"
cp "$build/$name" "$dest"
