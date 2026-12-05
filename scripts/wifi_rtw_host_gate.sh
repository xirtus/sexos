#!/usr/bin/env bash
# Realtek RTL8852CE Wi-Fi driver core (crates/sex-wifi-rtw) on the host: chip
# table, the firmware file format (synthetic containers, plus the real
# linux-firmware rtw8852c images when they can be fetched), and the PCIe
# power-on sequence against a simulated chip, including its timeouts, the
# firmware download, and the efuse read (main and DAV maps, logical unpacking,
# MAC/RFE/crystal/TSSI/gain parse, phycap trims) against simulated efuses, and
# the BB/RF parameter tables (generated from pinned Linux rtw89, checked against
# their source when it can be fetched) walked and written to the simulated chip,
# and the MAC init after firmware ready (BB/RF enable, DMAC/CMAC, normal-mode
# packet memory, flow control, CMAC0, error masks; tests/init.rs), and the
# start sequence over all of it in Linux's order (PCIe post-init, BB/RF reset,
# tables, PPDU status, RTS threshold, interrupt masks, and the host commands
# byte for byte; the PHY dm init is a marked gap; tests/start.rs).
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
rc=0; python3 -I scripts/gen_rtw8852c_tables.py --check || rc=$?
case "$rc" in
  0) ;;
  3) echo "[gate.wifi.rtw] note: table source not fetched; generated-table check skipped" ;;
  *) echo "[gate.wifi.rtw] FAIL generated BB/RF tables are stale" >&2; exit 1 ;;
esac
cargo test -p sex-wifi-rtw --locked -- --nocapture
echo "[gate.wifi.rtw.result] PASS scope=driver_core_host_not_radio"
