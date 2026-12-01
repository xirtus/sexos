#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "$(dirname "$0")/../.."
output="${1:-$PWD/target/kaleidoscope-linux}"
target_dir="${CARGO_TARGET_DIR:-$PWD/target}"
if [ "$(uname -m)" = x86_64 ]; then
  for tool in wasm2c clang llvm-ar; do
    if ! command -v "$tool" >/dev/null; then
      echo "Install $tool to build the native JavaScript engine." >&2
      exit 1
    fi
  done
fi
SEXJS_NATIVE=1 CARGO_TARGET_DIR="$target_dir" cargo build --locked --release -p sex-web --example site
install -d "$output"
install -m 755 ports/linux/kaleidoscope "$output/kaleidoscope"
install -m 755 "$target_dir/release/examples/site" "$output/kaleidoscope-render"
echo "$output/kaleidoscope"
