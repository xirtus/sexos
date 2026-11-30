#!/usr/bin/env bash
# Satin (Vulkan compute driver core) and Bobbin (SPIR-V to Ampere sm_86 compiler) on the
# host: SPIR-V lowering, register allocation, instruction words against CUDA-built
# kernels, QMD / method offsets against NVIDIA's MIT class headers, and whole kernels run
# on a simulated GA104 (push buffers, GPFIFO, fences). Then NVIDIA's own nvdisasm reads
# every kernel Bobbin emitted and must print what Bobbin says it emitted.
# SATIN_ORACLE=required (CI) makes a missing nvdisasm an error; SATIN_ORACLE=skip runs
# the host tests only. No GPU here: the chip is
# proven on the x17.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"
TEST_DIR="$(mktemp -d "${TMPDIR:-/tmp}/sexos-satin.XXXXXX")"
trap 'rm -rf "$TEST_DIR"' EXIT
R="rustc --edition=2021 -O -C overflow-checks=on"
$R --crate-type=rlib --crate-name sex_bobbin crates/sex-bobbin/src/lib.rs --out-dir "$TEST_DIR"
$R --crate-type=rlib --crate-name sex_satin -L "$TEST_DIR" --extern sex_bobbin="$TEST_DIR/libsex_bobbin.rlib" \
  crates/sex-satin/src/lib.rs --out-dir "$TEST_DIR"
EXT="-L $TEST_DIR --extern sex_bobbin=$TEST_DIR/libsex_bobbin.rlib --extern sex_satin=$TEST_DIR/libsex_satin.rlib"
export BOBBIN_OUT="$TEST_DIR/kernels"
for t in crates/sex-bobbin/tests/*.rs crates/sex-satin/tests/*.rs; do
  name="$(basename "$(dirname "$(dirname "$t")")")-$(basename "$t" .rs)"
  # shellcheck disable=SC2086
  $R --test $EXT "$t" -o "$TEST_DIR/$name"
  "$TEST_DIR/$name" -q
done
echo "[gate.satin] host tests PASS"

NVDISASM=""
if [ "${SATIN_ORACLE:-}" = "skip" ]; then
  echo "[gate.satin.result] PASS scope=host_tests_only (oracle skipped)"
  exit 0
elif [ -n "${NVDISASM_BIN:-}" ]; then
  NVDISASM="$NVDISASM_BIN"
elif python3 -m pip --version >/dev/null 2>&1; then
  if python3 -m pip install -q --disable-pip-version-check --no-deps --target "$TEST_DIR/nv" nvidia-cuda-nvdisasm >/dev/null 2>&1; then
    NVDISASM="$(find "$TEST_DIR/nv" -type f -name nvdisasm | head -n1)"
    [ -n "$NVDISASM" ] && chmod +x "$NVDISASM"
  fi
fi
if [ -z "$NVDISASM" ]; then
  if [ "${SATIN_ORACLE:-}" = "required" ]; then
    echo "[gate.satin.result] FAIL nvdisasm not available"
    exit 1
  fi
  echo "[gate.satin] note: nvdisasm not available; oracle skipped"
  echo "[gate.satin.result] PASS scope=host_tests_only"
  exit 0
fi
"$NVDISASM" --version | tail -n1 || true
python3 scripts/satin_oracle.py "$NVDISASM" "$BOBBIN_OUT"

# Yardstick, never a gate: Bobbin's code against ptxas on CUDA-C ports of the same
# kernels (crates/sex-bobbin/bench). Needs ptxas (nvidia-cuda-nvcc wheel) and clang.
PTXAS="${PTXAS_BIN:-}"
if [ -z "$PTXAS" ] && python3 -m pip --version >/dev/null 2>&1 &&
   python3 -m pip install -q --disable-pip-version-check --no-deps --target "$TEST_DIR/nvcc" nvidia-cuda-nvcc >/dev/null 2>&1; then
  PTXAS="$(find "$TEST_DIR/nvcc" -type f -name ptxas | head -n1)"
  [ -n "$PTXAS" ] && chmod +x "$PTXAS"
fi
CLANG="${CLANG_BIN:-$(command -v clang-18 || command -v clang || true)}"
if [ -n "$PTXAS" ] && [ -n "$CLANG" ]; then
  python3 scripts/satin_ptxas_compare.py "$PTXAS" "$NVDISASM" "$CLANG" "$BOBBIN_OUT" crates/sex-bobbin/bench ||
    echo "[satin.ptxas] note: comparison failed to run (report only, gate unaffected)"
else
  echo "[satin.ptxas] note: ptxas or clang not available; comparison with ptxas skipped"
fi
echo "[gate.satin.result] PASS scope=satin_bobbin_host_and_nvdisasm_not_gpu"
