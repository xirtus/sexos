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
# byte for byte; tests/start.rs), and the PHY dm init in Linux's order
# (thermal meter, bb_sethw, CCX/IFS-CLM, PHY status bitmaps, DIG, CFO, EDCCA,
# TX power unit and reference, efuse trims, TX/RX path setup; RF reads and
# masked writes through SWSI; tests/dm.rs) with the RF calibrations at init
# (RCK, DACK, RX DCK with their generated tables; tests/rfk.rs), and the host
# interface above the rings (RX descriptors and packets from their segments,
# release reports, C2H events and command acks, the firmware capability report
# over the H2C/C2H registers, the station interface's port registers and host
# commands byte for byte; tests/hostif.rs), channel switching with the TX
# power setup (by-rate, limits from generated Linux tables per regulation;
# tests/channel.rs, tests/txpwr.rs), the TSSI and DPK calibrations of a
# channel switch (TSSI thermal tables from firmware element 18 or the
# generated Linux fallback, efuse DE, tssi_scan on a band change, the DPK
# stepper with its retry and soft timeouts; tests/tssi_dpk.rs), the
# firmware-offloaded hardware scan (probe-request templates, the channel
# list with 6 GHz PSC rules, scan offload start/stop byte for byte, the scan
# notify and packet-offload answers, frames with channel and PPDU-status
# signal, the restore of the operating channel and chip state, the abort,
# the world-domain default channel list; tests/scan.rs), the register
# names of all of it compared with the pinned Linux headers and the
# calibration tables with their pinned source when those can be fetched.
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
rc=0; python3 -I scripts/gen_rtw8852c_rfk_tables.py --check || rc=$?
case "$rc" in
  0) ;;
  3) echo "[gate.wifi.rtw] note: RF calibration table source not fetched; generated-table check skipped" ;;
  *) echo "[gate.wifi.rtw] FAIL generated RF calibration tables are stale" >&2; exit 1 ;;
esac
rc=0; python3 -I scripts/gen_rtw8852c_txpwr_tables.py --check || rc=$?
case "$rc" in
  0) ;;
  3) echo "[gate.wifi.rtw] note: TX power table source not fetched; generated-table check skipped" ;;
  *) echo "[gate.wifi.rtw] FAIL generated TX power tables are stale" >&2; exit 1 ;;
esac
rc=0; python3 -I scripts/check_rtw_dm_regs.py || rc=$?
case "$rc" in
  0) ;;
  3) echo "[gate.wifi.rtw] note: Linux headers not fetched; dm/rfk/hostif register check skipped" ;;
  *) echo "[gate.wifi.rtw] FAIL dm_regs.rs, rfk_regs.rs, hostif_regs.rs, channel_regs.rs, txpwr_regs.rs, tssi_dpk_regs.rs or scan_regs.rs differs from the Linux headers" >&2; exit 1 ;;
esac
cargo test -p sex-wifi-rtw --locked -- --nocapture
echo "[gate.wifi.rtw.result] PASS scope=driver_core_host_not_radio"
