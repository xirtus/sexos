#!/usr/bin/env bash
# Radeon acceleration bring-up (crates/sex-gpu-amd-accel): PSP firmware loading,
# SMU messages, the GFX ring, SDMA, MES and compute queues, checked on the host against a
# simulated Strix Halo GPU.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEST_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sexos-amd-accel.XXXXXX")"
trap 'rm -rf "$TEST_DIR"' EXIT
R="rustc --edition=2021 -O -C overflow-checks=on"
$R --crate-type=rlib --crate-name sex_gpu_amd "$ROOT_DIR/crates/sex-gpu-amd/src/lib.rs" --out-dir "$TEST_DIR"
$R -D warnings --crate-type=rlib --crate-name sex_gpu_amd_accel -L "$TEST_DIR" --extern sex_gpu_amd="$TEST_DIR/libsex_gpu_amd.rlib" \
  "$ROOT_DIR/crates/sex-gpu-amd-accel/src/lib.rs" --out-dir "$TEST_DIR"
for t in "$ROOT_DIR"/crates/sex-gpu-amd-accel/tests/*.rs; do
  name="amd-accel-$(basename "$t" .rs)"
  $R --test -L "$TEST_DIR" --extern sex_gpu_amd_accel="$TEST_DIR/libsex_gpu_amd_accel.rlib" "$t" -o "$TEST_DIR/$name"
  "$TEST_DIR/$name" -q
done
echo "[amd.accel.host.gate] PASS"
