#!/usr/bin/env bash
# AMD Audio Coprocessor (crates/sex-acp): power-up, reset, pins, PDM microphone
# capture and the SoundWire managers (link start, commands, numbering the A14's
# RT721), and the RT721 codec driver (crates/sex-rt721: Linux's setup sequences,
# mixer, jack and buttons), checked on the host against register and bus models.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"
cargo test --locked -p sex-acp
cargo test --locked -p sex-rt721
echo "[acp.host.gate] PASS"
