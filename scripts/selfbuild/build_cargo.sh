#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Cross-builds cargo as a native SexOS program (path B6).
#
# Source: `src/tools/cargo` inside the same pinned Rust source archive that
# build_rustc.sh verifies, so cargo and rustc always match the tree's nightly.
# It applies patches/cargo-sexos/*.patch and replaces cargo's C-backed crates
# (libgit2, libcurl, SQLite, and friends) with the Rust stand-ins in
# scripts/selfbuild/cargo-sexos/. The result is one static ELF with no C code.
#
# Output: WORK_DIR/cargo (stripped), checked for dynamic dependencies and for
# the protection-key byte patterns the kernel refuses in code pages.
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
WORK_DIR="${SEXOS_RUSTC_WORK_DIR:-$ROOT_DIR/target/selfbuild/rustc}"
PREPARE_ONLY=0
usage() { echo "Usage: $0 [--prepare-only] [--work-dir DIR]" >&2; }
while (($#)); do
  case "$1" in
    --prepare-only) PREPARE_ONLY=1; shift ;;
    --work-dir) [[ $# -ge 2 ]] || { usage; exit 2; }; WORK_DIR="$2"; shift 2 ;;
    *) usage; exit 2 ;;
  esac
done

# Same archive, same hash check, same std overlay as the compiler build.
bash "$ROOT_DIR/scripts/selfbuild/build_rustc.sh" --prepare-only --work-dir "$WORK_DIR" >/dev/null
WORK_DIR="$(cd "$WORK_DIR" && pwd)"
SOURCE_DIR="$WORK_DIR/rustc-nightly-src"
CARGO_DIR="$SOURCE_DIR/src/tools/cargo"
STUBS="$ROOT_DIR/scripts/selfbuild/cargo-sexos"
[[ -f "$CARGO_DIR/Cargo.toml" ]] || { echo "missing cargo source: $CARGO_DIR" >&2; exit 1; }

shopt -s nullglob
for patch in "$ROOT_DIR"/patches/cargo-sexos/*.patch; do
  patch_sha="$(sha256sum "$patch" | cut -d' ' -f1)"
  patch_mark="$SOURCE_DIR/.sexos-applied-cargo-$(basename "$patch").sha256"
  if [[ -f "$patch_mark" ]]; then
    [[ "$(cat "$patch_mark")" == "$patch_sha" ]] || {
      echo "$patch changed after application; use a fresh work directory" >&2; exit 1
    }
    continue
  fi
  if patch -d "$SOURCE_DIR" -p1 --forward --batch --dry-run < "$patch" >/dev/null 2>&1; then
    patch -d "$SOURCE_DIR" -p1 --forward --batch < "$patch" >/dev/null
  elif ! patch -d "$SOURCE_DIR" -p1 --reverse --batch --dry-run < "$patch" >/dev/null 2>&1; then
    echo "Cannot apply or verify $patch against the pinned Rust source" >&2; exit 1
  fi
  printf '%s\n' "$patch_sha" > "$patch_mark"
done
# The stand-ins drop whole dependency trees (libgit2, curl, OpenSSL, SQLite, gitoxide),
# so the build uses its own committed lock file instead of upstream's.
cp "$STUBS/Cargo.lock" "$CARGO_DIR/Cargo.lock"
echo "Pinned cargo source prepared at $CARGO_DIR"
if ((PREPARE_ONLY)); then exit 0; fi

HOST_TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
HOST_RUST_BIN="$(rustc --print sysroot)/lib/rustlib/$HOST_TRIPLE/bin"
export SEXOS_RUSTC_LLD="${SEXOS_RUSTC_LLD:-$(command -v lld || echo "$HOST_RUST_BIN/rust-lld")}"
"$SEXOS_RUSTC_LLD" -flavor gnu --version >/dev/null || { echo "cannot run ELF linker: $SEXOS_RUSTC_LLD" >&2; exit 1; }
command -v llvm-strip >/dev/null || { echo 'llvm-strip is required' >&2; exit 1; }
command -v llvm-readelf >/dev/null || { echo 'llvm-readelf is required' >&2; exit 1; }

# Each stand-in carries the exact version cargo's lock file names, so the lock
# stays as upstream wrote it apart from the lines the patches change.
patches=()
for name in git2 git2-curl libgit2-sys curl curl-sys rusqlite gix opener filetime home is_executable; do
  patches+=(--config "patch.crates-io.$name.path=\"$STUBS/$name\"")
done
tar_dir="$(ls -d "$SOURCE_DIR"/vendor/tar-0.4.46)"
patches+=(--config "patch.crates-io.tar.path=\"$tar_dir\"")

export __CARGO_TESTS_ONLY_SRC_ROOT
__CARGO_TESTS_ONLY_SRC_ROOT="$(cd "$ROOT_DIR" && python3 scripts/sex_std_source.py)"
TARGET_DIR="$WORK_DIR/cargo-target"
# rustc_link.py retries LLD section-shuffle seeds until no refused byte triple
# sits in a code page; the host linker still links build scripts. A shuffle
# cannot move a triple that lies inside one function: sha2 0.11's unrolled
# SHA-256 compiles to `rol $0xf` followed by `add %ebp,%edi` (.. 0f 01 ef), so
# cargo takes sha2's compact software rounds instead.
CARGO_TARGET_DIR="$TARGET_DIR" \
RUSTFLAGS="-C relocation-model=pic -C link-arg=-pie -C linker=$ROOT_DIR/scripts/selfbuild/rustc_link.py --cfg sha2_backend_soft=\"compact\"" \
  cargo build \
    -Z json-target-spec \
    -Z build-std=std,panic_abort \
    -Z build-std-features=compiler-builtins-mem \
    --manifest-path "$CARGO_DIR/Cargo.toml" \
    --target "$ROOT_DIR/x86_64-sex-std.json" \
    --release --locked --no-default-features --bin cargo \
    "${patches[@]}"

BUILT="$TARGET_DIR/x86_64-sex-std/release/cargo"
[[ -f "$BUILT" ]] || { echo "missing SexOS cargo ELF: $BUILT" >&2; exit 1; }
llvm-strip --strip-all -o "$WORK_DIR/cargo" "$BUILT"
python3 "$ROOT_DIR/scripts/selfbuild/rustc_link.py" --check "$WORK_DIR/cargo"
python3 - "$WORK_DIR/cargo" <<'PY'
from pathlib import Path
import subprocess, sys
p = Path(sys.argv[1])
data = p.read_bytes()
if data[:4] != b'\x7fELF' or int.from_bytes(data[18:20], 'little') != 62:
    raise SystemExit(f'{p}: not an x86_64 ELF')
headers = subprocess.check_output(['llvm-readelf', '-lW', str(p)], text=True)
dynamic = subprocess.check_output(['llvm-readelf', '-dW', str(p)], text=True)
if 'INTERP' in headers or '(NEEDED)' in dynamic:
    raise SystemExit(f'{p}: unexpected dynamic interpreter or dependency')
print(f'SexOS cargo ELF: {p} ({len(data)} bytes), no PT_INTERP or DT_NEEDED')
PY
