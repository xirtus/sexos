#!/usr/bin/env bash
# Realtek RTL8852CE Wi-Fi driver core (crates/sex-wifi-rtw) on the host: chip
# table, the firmware file format (synthetic containers, plus the real
# linux-firmware rtw8852c images when they can be fetched), and the PCIe
# power-on sequence against a simulated chip, including its timeouts, the
# firmware download, and the efuse read (main and DAV maps, logical unpacking,
# MAC/RFE/crystal/TSSI/gain parse, phycap trims) against simulated efuses.
# No radio here: the chip itself is only proven on the ASUS TUF A14.
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"
FW_DIR="$ROOT_DIR/target/rtw-firmware"
if bash scripts/fetch_rtw_firmware.sh "$FW_DIR"; then
  export SEXOS_RTW_FIRMWARE_DIR="$FW_DIR"
else
  echo "[gate.wifi.rtw] note: firmware not fetched; real-image test skipped"
fi
cargo test -p sex-wifi-rtw --locked -- --nocapture
echo "[gate.wifi.rtw.result] PASS scope=driver_core_host_not_radio"
