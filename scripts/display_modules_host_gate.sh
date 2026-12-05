#!/usr/bin/env bash
# Display's library modules (compositor building blocks not yet wired into the
# live present path) and SilkBar's standalone planners, tested on the host.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sexos-display-modules.XXXXXX")"
trap 'rm -rf "$TEST_DIR"' EXIT
cargo test --locked -q --manifest-path "$ROOT_DIR/Cargo.toml" -p sexdisplay --lib
for module in status_pills; do
  rustc --edition=2021 --test --crate-name "$module" "$ROOT_DIR/servers/silkbar/src/$module.rs" -o "$TEST_DIR/$module"
  "$TEST_DIR/$module"
done
echo '[gate.display_modules.result] PASS scope=sexdisplay_lib_modules_and_silkbar_status_pills_host'
