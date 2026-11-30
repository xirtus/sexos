#!/bin/bash
# SPDX-License-Identifier: GPL-3.0-only
set -euo pipefail
cd "$(dirname "$0")/../.."
root="$PWD"
bundle="${1:-$root/target/Kaleidoscope.app}"
case "$bundle" in /*) ;; *) bundle="$root/$bundle";; esac
target_dir="${CARGO_TARGET_DIR:-$root/target}"
command -v wasm2c >/dev/null || { echo 'The native JavaScript engine build requires wasm2c (WABT).' >&2; exit 1; }
SEXJS_NATIVE=1 cargo build --locked --release -p sex-web --example site
contents="$bundle/Contents"
mkdir -p "$contents/MacOS" "$contents/Resources"
cp ports/macos/Kaleidoscope/Info.plist "$contents/Info.plist"
cp "$target_dir/release/examples/site" "$contents/MacOS/kaleidoscope-render"
xcrun swiftc -O -framework AppKit -framework AVKit ports/macos/Kaleidoscope/*.swift -o "$contents/MacOS/Kaleidoscope"
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
# A pinned standalone resolver supplies public YouTube HLS addresses to AVKit.
# KALEIDOSCOPE_YTDLP can point to a previously downloaded copy for offline builds.
resolver_version=2026.10.26
resolver_sha=0f922c15ccc0b83eefa1c8bc9104e434318c4bf16e408e1ee93b7745a6efe0aa
resolver="${KALEIDOSCOPE_YTDLP:-$target_dir/yt-dlp-$resolver_version-macos}"
if [ ! -f "$resolver" ]; then
  curl --fail --location --silent --show-error --retry 2 \
    "https://github.com/yt-dlp/yt-dlp/releases/download/$resolver_version/yt-dlp_macos" -o "$scratch/yt-dlp"
  printf '%s  %s\n' "$resolver_sha" "$scratch/yt-dlp" | shasum -a 256 -c - >/dev/null
  mkdir -p "$(dirname "$resolver")"
  cp "$scratch/yt-dlp" "$resolver"
fi
printf '%s  %s\n' "$resolver_sha" "$resolver" | shasum -a 256 -c - >/dev/null
install -m 755 "$resolver" "$contents/MacOS/yt-dlp"
mkdir -p "$contents/Resources/licenses"
cp ports/macos/licenses/* "$contents/Resources/licenses/"
iconset="$scratch/Kaleidoscope.iconset"
mkdir "$iconset"
for side in 16 32 128 256; do
  cp "assets/icons/png/$side/kaleidoscope.png" "$iconset/icon_${side}x${side}.png"
  double=$((side * 2))
  if [ -f "assets/icons/png/$double/kaleidoscope.png" ]; then
    cp "assets/icons/png/$double/kaleidoscope.png" "$iconset/icon_${side}x${side}@2x.png"
  fi
done
iconutil -c icns "$iconset" -o "$contents/Resources/Kaleidoscope.icns"
# A local saved-page test is optional. Published source builds open live URLs.
if [ -n "${KALEIDOSCOPE_TRAIN_SNAPSHOT:-}" ]; then
  test -f "$KALEIDOSCOPE_TRAIN_SNAPSHOT/metaspace.xirtus.com/index.html"
  mkdir -p "$contents/Resources/Train"
  ditto "$KALEIDOSCOPE_TRAIN_SNAPSHOT" "$contents/Resources/Train"
fi
codesign --force --sign - "$contents/MacOS/kaleidoscope-render"
codesign --force --sign - "$bundle"
codesign --verify --strict "$bundle"
echo "$bundle"
