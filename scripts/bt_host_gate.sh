#!/usr/bin/env bash
# Cufflinks (Bluetooth) on the host: HCI goldens, Security Manager spec vectors
# (AES-CMAC, f4/f5/f6/g2, P-256), the Intel firmware loader against a synthetic .sfi
# and a scripted controller (plus the real linux-firmware images when they can be
# fetched), a simulated controller through bring-up, scan and LE Secure Connections
# pairing, ATT/GATT and report-map goldens, a simulated BLE keyboard (HID over GATT)
# and classic HID mouse end to end, bonds, and the sex_pdx::bt_hci ring, HID mailbox
# and bt_bonds store. W3: the SBC encoder against an independent reference decoder
# (header, CRC, SNR in every mode), SDP, AVDTP and RTP, ACL flow control, a simulated
# A2DP headset end to end (pair, SDP, AVDTP setup both ways, the tone it decodes,
# suspend/resume/close, malformed peers), and the sex_pdx::bt_audio ring. W2b: the
# sex_pdx::bt_ui panel protocol (region snapshot and commands, panel lines through the
# Display wire, the panel model's keys, clicks and comparison dialog) and Cufflinks's
# pairing policy (tests/cufflinks_pairing.rs). W3b: AVRCP with a simulated headset
# (buttons as keys, absolute volume both ways, unencrypted links ignored, hostile and
# random AVCTP frames; crates/sex-bt/tests/avrcp_peers.rs), Cufflinks's button and
# volume mapping (tests/cufflinks_remote.rs) and the bt_audio master-volume words.
# Headset mic stage 1: RFCOMM sessions with credits, golden and hostile frames, and an
# HFP Audio Gateway call setup (crates/sex-bt/tests/hfp_rfcomm.rs).
# Stage 2: a simulated headset with a Hands-Free unit end to end in a2dp_peers.rs (SDP,
# RFCOMM, SLC, eSCO then SCO fallback, mic and speaker packets).
# No radio here: the controller itself is only proven on hardware (x17 receipt).
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"
FW_DIR="$ROOT_DIR/target/bt-firmware"
if bash scripts/fetch_bt_firmware.sh "$FW_DIR"; then
  export SEXOS_BT_FIRMWARE_DIR="$FW_DIR"
else
  echo "[gate.bt] note: firmware not fetched; real-image test skipped"
fi
cargo test -p sex-bt --locked
TMP="$(mktemp -d)"; trap 'rm -rf "$TMP"' EXIT
printf '#[path = "%s/crates/sex-pdx/src/bt_hci.rs"] pub mod bt_hci;\n#[path = "%s/crates/sex-pdx/src/bt_bonds.rs"] pub mod bt_bonds;\n#[path = "%s/crates/sex-pdx/src/bt_audio.rs"] pub mod bt_audio;\n#[path = "%s/crates/sex-pdx/src/bt_ui.rs"] pub mod bt_ui;\n' \
  "$ROOT_DIR" "$ROOT_DIR" "$ROOT_DIR" "$ROOT_DIR" > "$TMP/pdx_bt.rs"
rustc --edition=2021 --crate-name pdx_bt --test "$TMP/pdx_bt.rs" -o "$TMP/pdx_bt" && "$TMP/pdx_bt"
# W2b: the pairing policy (prompt vs first-setup window) as Cufflinks compiles it.
rustc --edition=2021 -A dead_code --test tests/cufflinks_pairing.rs -o "$TMP/cufflinks_pairing" && "$TMP/cufflinks_pairing"
# W3b: the headset's buttons and volume as Cufflinks compiles them.
rustc --edition=2021 -A dead_code --test tests/cufflinks_remote.rs -o "$TMP/cufflinks_remote" && "$TMP/cufflinks_remote"
echo "[gate.bt.result] PASS scope=host_stack_not_radio"
