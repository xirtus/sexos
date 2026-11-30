#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Cross-builds `wild` ITSELF as a native SexOS `x86_64-sex-std.json` static-PIE
# ELF program, linked by `wild` (`target/wild/bin/ld.wild` -> self-linked!).
#
# Uses `--no-default-features` on `libwild` (pure single-process Rust, `zlib-rs`
# without C `zstd` or `fork`) and `patches/wild/0004-hermit-sexos-host-tree.patch`
# over `crates/sex-std`.
#
# Output: ${1:-$ROOT/target/wild/sexos/wild}
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
OUT_BIN="${1:-$ROOT/target/wild/sexos/wild}"
WORK="${WILD_WORK_DIR:-${TMPDIR:-/tmp}/sexos-wild-work}"
GUEST_CRATE="${WILD_GUEST_CRATE_DIR:-${TMPDIR:-/tmp}/sexos-wild-guest-crate}"
GUEST_TARGET="${WILD_GUEST_TARGET_DIR:-${TMPDIR:-/tmp}/sexos-wild-guest-target}"

WILD_WORK_DIR="$WORK" bash "$ROOT/scripts/install_wild.sh" --with-source
HOST_WILD="${SEXOS_WILD_PREFIX:-$ROOT/target/wild}/bin/ld.wild"

rm -rf "$GUEST_CRATE"
mkdir -p "$GUEST_CRATE/src"

cat > "$GUEST_CRATE/Cargo.toml" <<EOF
[package]
name = "wild-sexos"
version = "0.11.0"
edition = "2024"

[[bin]]
name = "wild"
path = "src/main.rs"

[dependencies]
libwild = { path = "$WORK/libwild", default-features = false }
blake3 = { version = "1.0.0", default-features = false, features = ["pure"] }
sex-std = { path = "$ROOT/crates/sex-std" }
EOF

cp "$WORK/Cargo.lock" "$GUEST_CRATE/Cargo.lock"

cat > "$GUEST_CRATE/build.rs" <<'EOF'
fn main() {
    println!("cargo:rustc-link-arg-bins=-zstack-size=8388608");
    println!("cargo:rerun-if-env-changed=SEX_LAYOUT_SEED");
    if let Some(seed) = std::env::var("SEX_LAYOUT_SEED").ok().filter(|s| !s.is_empty() && s != "0") {
        println!("cargo:rustc-link-arg-bins=--shuffle-sections=.rodata*={seed}");
        println!("cargo:rustc-link-arg-bins=--shuffle-sections=.text*={seed}");
    }
}
EOF

cat > "$GUEST_CRATE/src/main.rs" <<'EOF'
use sex_std as _;

fn main() {
    if let Err(error) = run() {
        libwild::error::report_error_and_exit(&error)
    }
}

fn run() -> libwild::error::Result {
    libwild::init_timing()?;
    let mut args = libwild::Args::new(std::env::args)?;
    args.parse(std::env::args, &libwild::OsFileSystem)?;
    libwild::setup_tracing(&args)?;
    libwild::run(args)
}
EOF

Toolchain="$(sed -n 's/^channel *= *"\([^"]*\)".*/\1/p' "$ROOT/rust-toolchain.toml" | head -n1)"
if [[ -n "$Toolchain" ]]; then
  export RUSTUP_TOOLCHAIN="$Toolchain"
fi

export __CARGO_TESTS_ONLY_SRC_ROOT
__CARGO_TESTS_ONLY_SRC_ROOT="$(cd "$ROOT" && python3 scripts/sex_std_source.py)"

BUILT="$GUEST_TARGET/x86_64-sex-std/release/wild"
for seed in $(seq 0 64); do
  SEX_LAYOUT_SEED="$seed" \
  CARGO_TARGET_DIR="$GUEST_TARGET" \
  RUSTFLAGS="-C linker=$HOST_WILD -C relocation-model=pic -C link-arg=-pie -C opt-level=z" \
    cargo build \
      -Z json-target-spec \
      -Z build-std=std,panic_abort \
      -Z build-std-features=compiler-builtins-mem \
      --manifest-path "$GUEST_CRATE/Cargo.toml" \
      --target "$ROOT/x86_64-sex-std.json" \
      --release
  if python3 "$ROOT/scripts/key_bytes.py" "$BUILT"; then
    mkdir -p "$(dirname "$OUT_BIN")"
    strip_bin="${LLVM_STRIP:-$(command -v llvm-strip)}"
    "$strip_bin" --strip-debug --strip-unneeded -o "$OUT_BIN" "$BUILT"
    python3 "$ROOT/scripts/key_bytes.py" "$OUT_BIN"
    echo "[wild.sexos] built self-linked SexOS wild ELF at $OUT_BIN (seed=$seed, bytes=$(wc -c < "$OUT_BIN" | tr -d ' '))"
    exit 0
  fi
  echo "[wild.sexos] key_bytes hit at seed=$seed, retrying..."
done

echo "[FAIL] wild-sexos held a refused byte sequence across all 64 layout seeds" >&2
exit 1
