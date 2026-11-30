#!/usr/bin/env bash
# Qupid's "Keep watching" logic on the host: episodes from names, next file, skip and
# "Up next" cards (crates/sex-episodes/src/episodes.rs, segments.rs), and the sound
# boost/EQ/downmix (crates/sex-media/src/audio_dsp.rs).
set -euo pipefail
cd "$(dirname "$0")/.."
TEST_DIR="$(mktemp -d)"
trap 'rm -rf "$TEST_DIR"' EXIT
rustc --edition=2021 -A dead_code --test tests/qupid_binge.rs -o "$TEST_DIR/qupid-binge"
"$TEST_DIR/qupid-binge"
rustc --edition=2021 -A dead_code --test tests/qupid_sound.rs -o "$TEST_DIR/qupid-sound"
"$TEST_DIR/qupid-sound"
rustc --edition=2021 --test tests/brootlite_requests.rs -o "$TEST_DIR/brootlite-requests"
"$TEST_DIR/brootlite-requests"
rustc --edition=2021 --test apps/play/src/viewport.rs -o "$TEST_DIR/qupid-viewport"
"$TEST_DIR/qupid-viewport"
rustc --edition=2021 --test apps/play/src/torrent_file.rs -o "$TEST_DIR/qupid-torrent-file"
"$TEST_DIR/qupid-torrent-file"
rustc --edition=2021 --test apps/play/src/transport.rs -o "$TEST_DIR/qupid-transport"
"$TEST_DIR/qupid-transport"
