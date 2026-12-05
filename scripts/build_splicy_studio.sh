#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-only
# Builds Splicy Studio: Splicy's editor (core/: engine and egui interface) on sex-egui, for
# SexOS's standard library (x86_64-sex-std.json). Its own workspace (apps/splicy-studio),
# size-optimised with fat LTO to fit the 32 MiB program image.
# Output: apps/splicy-studio/target/x86_64-sex-std/release/splicy-studio, or under
# $CARGO_TARGET_DIR (an absolute path) when that is set, as CI does.
set -euo pipefail
cd "$(dirname "$0")/.."
# Splicy lives in its own repository (github.com/xirtus/Splicy), checked out here as a submodule.
[[ -f apps/splicy-studio/Cargo.toml ]] || git submodule update --init apps/splicy-studio
# Splicy's lock file lives in its repository, but the SexOS crates it uses by path
# (sex-egui, sex-std...) change here. Bring their entries up to date; every other
# locked version stays as Splicy's lock file has it.
(cd apps/splicy-studio && cargo update --workspace --quiet)
src="$(python3 scripts/sex_std_source.py)"
bin="${CARGO_TARGET_DIR:-apps/splicy-studio/target}/x86_64-sex-std/release/splicy-studio"
build() {
  # Why cargo rebuilds (it should not when nothing it uses changed): fingerprint reasons
  # go to target/.../splicy-studio.fingerprint.log; the runtime gate prints the first few.
  mkdir -p "$(dirname "$bin")"
  (cd apps/splicy-studio && CARGO_LOG=cargo::core::compiler::fingerprint=info SEX_LAYOUT_SEED="$1" __CARGO_TESTS_ONLY_SRC_ROOT="$src" RUSTFLAGS="-C relocation-model=pic -C link-arg=-pie" cargo build --locked --release \
    -Z build-std=std,panic_abort -Z build-std-features=compiler-builtins-mem \
    --target ../../x86_64-sex-std.json) 2> >(tee "$bin.fingerprint.log" | grep -v 'cargo::core::compiler::fingerprint' >&2)
}
# The loader refuses code holding WRPKRU/XRSTOR bytes (scripts/key_bytes.py): link again
# with the sections in another order until none are left. Each link is a fat-LTO build of
# the whole program (minutes), so the seed found last time is saved next to the binary
# (it rides CI's target cache) and tried first: when the binary comes out byte for byte
# as it was, nothing changed and a search from 0 would end at the same seed. Otherwise
# search from 0, so the result never depends on what the cache held.
seedfile="$bin.layout-seed"
saved="$(cat "$seedfile" 2>/dev/null || true)"
seed=0
if [[ $saved =~ ^[1-9][0-9]*$ && -f $bin ]]; then
  before="$(sha256sum "$bin" | cut -d' ' -f1)"
  build "$saved"
  if [[ "$(sha256sum "$bin" | cut -d' ' -f1)" == "$before" ]] && python3 scripts/key_bytes.py "$bin" >/dev/null; then
    echo "[layout] splicy-studio: unchanged at saved SEX_LAYOUT_SEED=$saved"
    seed=-1
  fi
fi
if [[ $seed -eq 0 ]]; then
  t0=$SECONDS
  build $seed
  echo "[layout] splicy-studio: seed 0 built in $((SECONDS - t0))s"
  while ! python3 scripts/key_bytes.py "$bin"; do
    seed=$((seed + 1)); [[ $seed -le 24 ]] || { echo "no clean layout found" >&2; exit 1; }
    t0=$SECONDS
    build $seed
    echo "[layout] splicy-studio: seed $seed built in $((SECONDS - t0))s"
  done
  echo "$seed" > "$seedfile"
fi
size=$(stat -c %s "$bin" 2>/dev/null || stat -f %z "$bin")
[[ $size -le 33554432 ]] || { echo "splicy-studio is $size bytes, over the 32 MiB program image" >&2; exit 1; }
ls -la "$bin"
