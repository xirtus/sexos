#!/usr/bin/env bash
# AMD Audio Coprocessor (crates/sex-acp): power-up, reset, pins, PDM microphone
# capture and the SoundWire managers (link start, commands, numbering the A14's
# RT721), checked on the host against register and bus models.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"
cargo test --locked -p sex-acp
echo "[acp.host.gate] PASS"
