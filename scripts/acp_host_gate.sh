#!/usr/bin/env bash
# AMD Audio Coprocessor (crates/sex-acp): power-up, reset, pins and PDM microphone
# capture, checked on the host against a register model.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"
cargo test --locked -p sex-acp
echo "[acp.host.gate] PASS"
