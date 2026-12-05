#!/usr/bin/env bash
# MediaTek MT7921/MT7922/MT7925 Wi-Fi driver core (crates/sex-wifi-mt76) on
# the host: chip table, the chip-bus address windows (fixed table generated
# from pinned Linux mt76, the L1 window, the MT7925's L2 window), the ROM
# patch and RAM code file formats (synthetic files, plus the real
# linux-firmware images when they can be fetched), the wake handshake and WF
# subsystem reset, the WFDMA rings, MCU command/event layouts, and the whole
# boot to "firmware ready" against a simulated chip whose boot ROM checks
# every command header and every downloaded byte. Every transcribed register
# value is compared with the pinned Linux headers when they can be fetched.
# No radio here: no MediaTek card has been in a SexOS machine yet.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"
FW_DIR="$ROOT_DIR/target/mt76-firmware"
if bash scripts/fetch_mt76_firmware.sh "$FW_DIR"; then
  export SEXOS_MT76_FIRMWARE_DIR="$FW_DIR"
else
  echo "[gate.wifi.mt76] note: firmware not fetched; real-image test skipped"
fi
rc=0; python3 -I scripts/gen_mt76_tables.py --check || rc=$?
case "$rc" in
  0) ;;
  3) echo "[gate.wifi.mt76] note: Linux mt76 source not fetched; remap table and register checks skipped" ;;
  *) echo "[gate.wifi.mt76] FAIL remap_tables.rs is stale or a register differs from Linux" >&2; exit 1 ;;
esac
cargo test -p sex-wifi-mt76 --locked -- --nocapture
echo "[gate.wifi.mt76.result] PASS scope=driver_core_host_not_radio"
