#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Self-build Path B6: cross-compiles upstream `rust-lang/cargo` (pinned to the
# `nightly-2026-07-22` toolchain commit `3efb1f477e99b42974b982d939fd100303cdf7db`)
# into a static PIE `x86_64-sex-std` SexOS program with ZERO C dependencies:
#   - No libcurl / curl-sys / libnghttp2-sys (replaced by pure-Rust HTTP/1.1 + SexOS sex-tls)
#   - No OpenSSL / openssl-sys (TLS 1.2/1.3 via crates/sex-tls + webpki-roots + RustCrypto)
#   - No libgit2 / libssh2 / gix (vendored + sparse HTTP registry workflow)
#   - No SQLite / libsqlite3-sys (pure-Rust GlobalCacheTracker)
#   - No C libz-sys (zlib-rs pure-Rust flate2 backend)
#
# Usage:
#   scripts/selfbuild/build_cargo.sh [--work-dir /tmp/sexos-cargo-work] [--out-dir /tmp/sexos-cargo-out] [--apply-only]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
CARGO_REPO="https://github.com/rust-lang/cargo.git"
CARGO_COMMIT="3efb1f477e99b42974b982d939fd100303cdf7db"
TOOLCHAIN="nightly-2026-07-22"

WORK_DIR="${SEXOS_CARGO_WORK:-/tmp/sexos-cargo-work}"
OUT_DIR="${SEXOS_CARGO_OUT:-/tmp/sexos-cargo-out}"
APPLY_ONLY=0

while [[ $# -gt 0 ]]; do
  case "$1" in
    --work-dir) WORK_DIR="$2"; shift 2 ;;
    --out-dir) OUT_DIR="$2"; shift 2 ;;
    --apply-only) APPLY_ONLY=1; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

case "$WORK_DIR" in
  "$ROOT"|"$ROOT"/*)
    echo "error: --work-dir ($WORK_DIR) must be outside the SexOS git tree ($ROOT)" >&2
    exit 2
    ;;
esac

mkdir -p "$WORK_DIR"
if [[ ! -d "$WORK_DIR/.git" ]]; then
  git -C "$WORK_DIR" init -q
  git -C "$WORK_DIR" remote add origin "$CARGO_REPO"
fi

if ! git -C "$WORK_DIR" cat-file -e "${CARGO_COMMIT}^{commit}" 2>/dev/null; then
  echo "[cargo-sexos] fetching rust-lang/cargo @ $CARGO_COMMIT ..."
  git -C "$WORK_DIR" fetch --depth 1 origin "$CARGO_COMMIT"
fi

echo "[cargo-sexos] resetting $WORK_DIR to $CARGO_COMMIT ..."
rm -f "$WORK_DIR/sexos-tree"
git -C "$WORK_DIR" checkout -f -q "$CARGO_COMMIT"
git -C "$WORK_DIR" clean -fdx -q -e target

for patch in "$ROOT"/patches/cargo-sexos/*.patch; do
  echo "[cargo-sexos] applying $(basename "$patch") ..."
  git -C "$WORK_DIR" apply --check "$patch"
  git -C "$WORK_DIR" apply "$patch"
done

ln -sfn "$ROOT" "$WORK_DIR/sexos-tree"

if [[ $APPLY_ONLY -eq 1 ]]; then
  echo "[cargo-sexos] patches applied cleanly at $WORK_DIR"
  exit 0
fi

STD_SRC="$(cd "$ROOT" && python3 scripts/sex_std_source.py)"
TARGET_JSON="$ROOT/x86_64-sex-std.json"
SYSROOT="$(rustc +"$TOOLCHAIN" --print sysroot)"
LLVM_BIN="$SYSROOT/lib/rustlib/$(rustc +"$TOOLCHAIN" -vV | awk '/^host:/ {print $2}')/bin"
READELF="${LLVM_READELF:-$LLVM_BIN/llvm-readelf}"
STRIP="${LLVM_STRIP:-$LLVM_BIN/llvm-strip}"
export PATH="$LLVM_BIN:$PATH"
# The pinned macOS rustup sysroot does not ship llvm-readelf/llvm-strip.
# Use the host LLVM tools when they are not bundled with the toolchain.
[[ -x "$READELF" ]] || READELF="$(command -v llvm-readelf)"
[[ -x "$STRIP" ]] || STRIP="$(command -v llvm-strip)"

TARGET_DIR="${CARGO_TARGET_DIR:-$WORK_DIR/target}"
BIN="$TARGET_DIR/x86_64-sex-std/release/cargo"

build_with_seed() {
  local seed="$1"
  (
    cd "$WORK_DIR"
    SEX_LAYOUT_SEED="$seed" \
    CARGO_TARGET_DIR="$TARGET_DIR" \
    CARGO_UNSTABLE_JSON_TARGET_SPEC=true \
    __CARGO_TESTS_ONLY_SRC_ROOT="$STD_SRC" \
    RUSTFLAGS="-C relocation-model=pic -C link-arg=-pie" \
    cargo +"$TOOLCHAIN" build --locked --release \
      --bin cargo \
      -Z json-target-spec \
      -Z build-std=core,compiler_builtins,alloc,std,panic_abort \
      -Z build-std-features=compiler-builtins-mem \
      --target "$TARGET_JSON"
  )
}

seed=0
build_with_seed "$seed"
while ! python3 "$ROOT/scripts/key_bytes.py" "$BIN"; do
  seed=$((seed + 1))
  [[ $seed -le 24 ]] || { echo "[FAIL] no WRPKRU/XRSTOR-clean layout found after 24 seeds" >&2; exit 1; }
  echo "[cargo-sexos] key_bytes hit; relinking with SEX_LAYOUT_SEED=$seed ..."
  build_with_seed "$seed"
done

mkdir -p "$OUT_DIR"
cp "$BIN" "$OUT_DIR/cargo.unstripped"
"$STRIP" --strip-debug --strip-unneeded -o "$OUT_DIR/cargo" "$BIN"

# Verify stripped binary also passes key_bytes, is static PIE (no PT_INTERP), and fits <= 64 MiB.
if ! python3 "$ROOT/scripts/key_bytes.py" "$OUT_DIR/cargo"; then
  echo "[cargo-sexos] stripped binary hit key_bytes; keeping unstripped layout check..." >&2
  exit 1
fi

if "$READELF" -lW "$OUT_DIR/cargo" | grep -q 'INTERP'; then
  echo "[FAIL] $OUT_DIR/cargo has PT_INTERP (expected static PIE)" >&2
  exit 1
fi

unstripped_bytes=$(stat -c %s "$OUT_DIR/cargo.unstripped" 2>/dev/null || stat -f %z "$OUT_DIR/cargo.unstripped")
stripped_bytes=$(stat -c %s "$OUT_DIR/cargo" 2>/dev/null || stat -f %z "$OUT_DIR/cargo")
max_bytes=$((64 * 1024 * 1024))
if [[ $stripped_bytes -gt $max_bytes ]]; then
  echo "[FAIL] $OUT_DIR/cargo is $stripped_bytes bytes (> 64 MiB store limit)" >&2
  exit 1
fi

echo "[cargo-sexos] built x86_64-sex-std static PIE cargo:"
echo "  unstripped: $OUT_DIR/cargo.unstripped ($unstripped_bytes bytes)"
echo "  stripped:   $OUT_DIR/cargo ($stripped_bytes bytes)"
