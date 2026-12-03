#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds the pure-Rust `wild` ELF linker (MIT OR Apache-2.0,
# https://github.com/davidlattimore/wild) at a pinned commit with SexOS's
# upstream-ready patch series (patches/wild/*.patch), and installs it under
# target/wild/bin/{wild,ld,ld.wild} for SEXOS_LINKER=wild builds.
#
# Notes on the build, patches, and wrapper:
#   1. `wild`'s default `plugins` feature (GCC C LTO plugin callback ABI) uses
#      unstable `c_variadic` (`E0658`) on SexOS's pinned nightly-2026-07-22
#      toolchain (`rustc 1.99.0-nightly`). SexOS links Rust and static archives
#      directly without GCC LTO plugins, so we build `--no-default-features
#      --features fork,zstd`.
#   2. `patches/wild/*.patch` applies surgical upstream-ready fixes documented in
#      `docs/handoff/WILD_LINKER_GAPS.md` (`--no-dependent-libraries`,
#      `--shuffle-sections=<glob>=<seed>`, UTF-8 comments in linker scripts, and
#      omitting unmapped file headers when `SECTIONS` sets an unpadded base).
#   3. `ld.wild` sets `LDEMULATION=elf_x86_64` by default and execs the `ld`
#      symlink to `wild`, giving `wild` an `argv[0]` stem of `ld` (ELF mode even
#      when `-flavor gnu` is omitted on macOS hosts) and targeting `elf_x86_64`
#      even when `rustc` (`ld.lld` flavor) omits `-m elf_x86_64`.
#
# Environment overrides:
#   SEXOS_WILD_PREFIX   install prefix (default: $ROOT/target/wild)
#   WILD_WORK_DIR       external build checkout (default: ${TMPDIR:-/tmp}/sexos-wild-work)
#   WILD_REPO           upstream git URL
#   WILD_COMMIT         pinned commit SHA
#   WILD_NEED_SOURCE    set: make the checkout even when the linker is cached
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
WILD_REPO="${WILD_REPO:-https://github.com/davidlattimore/wild.git}"
WILD_COMMIT="${WILD_COMMIT:-fd9568163e8f1ea1bc2cef62d141faf5c12b08dc}"
OUT="${SEXOS_WILD_PREFIX:-$ROOT/target/wild}"
WORK="${WILD_WORK_DIR:-${TMPDIR:-/tmp}/sexos-wild-work}"
PATCH_DIR="$ROOT/patches/wild"

PATCH_HASH="$(python3 - "$PATCH_DIR" <<'PY'
import hashlib, pathlib, sys
h = hashlib.sha256()
pdir = pathlib.Path(sys.argv[1])
for p in sorted(pdir.glob('*.patch')):
    h.update(p.name.encode() + b'\0' + p.read_bytes() + b'\0')
print(h.hexdigest())
PY
)"
EXPECTED_PIN="${WILD_COMMIT}:${PATCH_HASH}"

write_wrappers() {
  mkdir -p "$OUT/bin"
  ln -sf wild "$OUT/bin/ld"
  cat > "$OUT/bin/ld.wild" <<'EOF'
#!/bin/sh
LDEMULATION="${LDEMULATION:-elf_x86_64}"
export LDEMULATION
exec "$(dirname "$0")/ld" "$@"
EOF
  chmod 0755 "$OUT/bin/ld.wild"
}

# The pinned, patched source in $WORK (the build below, and the SexOS guest build in
# scripts/selfbuild/build_wild_sexos.sh, which asks for it with WILD_NEED_SOURCE=1).
source_checkout() {
  mkdir -p "$WORK"
  if [[ ! -d "$WORK/.git" ]]; then
    rm -rf "$WORK"
    git init -q "$WORK"
    git -C "$WORK" remote add origin "$WILD_REPO"
  fi

  if ! git -C "$WORK" cat-file -e "${WILD_COMMIT}^{commit}" 2>/dev/null; then
    git -C "$WORK" fetch -q --depth=1 origin "$WILD_COMMIT"
  fi
  git -C "$WORK" checkout -q --force --detach "$WILD_COMMIT"
  git -C "$WORK" reset -q --hard "$WILD_COMMIT"
  git -C "$WORK" clean -fdq

  for patch in "$PATCH_DIR"/*.patch; do
    [[ -f "$patch" ]] || continue
    echo "[wild] applying $(basename "$patch")"
    git -C "$WORK" apply "$patch"
  done
}

if [[ -x "$OUT/bin/wild" ]] \
  && [[ "$(cat "$OUT/source-pin" 2>/dev/null || true)" == "$EXPECTED_PIN" ]] \
  && "$OUT/bin/wild" --version >/dev/null 2>&1; then
  write_wrappers
  echo "[wild] cached at $OUT/bin/ld.wild ($("$OUT/bin/wild" --version))"
  # A cached linker has no checkout beside it on a fresh machine.
  if [[ -n "${WILD_NEED_SOURCE:-}" && ! -f "$WORK/Cargo.lock" ]]; then source_checkout; fi
  exit 0
fi

source_checkout

Toolchain="$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' "$ROOT/rust-toolchain.toml" | head -n1)"
if [[ -n "$Toolchain" ]]; then
  export RUSTUP_TOOLCHAIN="$Toolchain"
fi

echo "[wild] building wild-linker @ $WILD_COMMIT in $WORK ..."
(
  cd "$WORK"
  cargo build --release --locked \
    -p wild-linker --bin wild \
    --no-default-features --features fork,zstd
)

mkdir -p "$OUT/bin" "$OUT/share/licenses"
cp "$WORK/target/release/wild" "$OUT/bin/wild"
chmod 0755 "$OUT/bin/wild"
for lic in LICENSE-MIT LICENSE-APACHE; do
  [[ -f "$WORK/$lic" ]] && cp "$WORK/$lic" "$OUT/share/licenses/$lic"
done
write_wrappers
printf '%s\n' "$EXPECTED_PIN" > "$OUT/source-pin"

echo "[wild] installed $OUT/bin/ld.wild ($("$OUT/bin/wild" --version))"
