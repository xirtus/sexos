#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Input's gesture, keymap-layer, chord and pointer-acceleration modules on the
# host. They are not on the live input path yet.
set -euo pipefail
cd "$(dirname "$0")/.."
TEST_DIR="$(mktemp -d)"
trap 'rm -rf "$TEST_DIR"' EXIT
# keymap_layers includes chord_engine and pointer_accel.
for m in gestures keymap_layers; do
  rustc --edition=2021 --test -D warnings "servers/sexinput/src/$m.rs" -o "$TEST_DIR/input-$m"
  "$TEST_DIR/input-$m"
done
