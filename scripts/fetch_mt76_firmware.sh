#!/usr/bin/env bash
# Fetch the MediaTek MT7921/MT7922/MT7925 Wi-Fi firmware (ROM patch + WM RAM
# code) from linux-firmware, pinned to one commit and checked by SHA-256.
# MediaTek's redistributable blobs (LICENCE.mediatek): data files shipped
# beside SexOS, loaded by the driver at start, never linked into it.
# Usage: scripts/fetch_mt76_firmware.sh [out-dir]   (default target/mt76-firmware)
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$ROOT_DIR/target/mt76-firmware}"
COMMIT=69e51bb26f3fa3e118dd770f1962a93bed690dc1
BASE="https://gitlab.com/kernel-firmware/linux-firmware/-/raw/$COMMIT"
while read -r sum name; do
  [ -n "$name" ] || continue
  mkdir -p "$OUT/$(dirname "$name")"
  if [ -f "$OUT/$name" ] && echo "$sum  $OUT/$name" | sha256sum -c --quiet - 2>/dev/null; then continue; fi
  for attempt in 1 2 3 4 5; do
    rc=0; curl -sSfL --connect-timeout 20 -o "$OUT/$name.part" "$BASE/$name" || rc=$?
    [ "$rc" = 0 ] && break
    case "$rc" in 6|7|28) echo "[firmware.fetch] FAIL host unreachable rc=$rc" >&2; exit 1;; esac
    # GitLab answers 429 to bursts: back off and try again.
    [ "$attempt" = 5 ] && { echo "[wifi.mt76.firmware] FAIL fetch $name" >&2; exit 1; }
    sleep $((attempt * 4))
  done
  echo "$sum  $OUT/$name.part" | sha256sum -c --quiet - || { echo "[wifi.mt76.firmware] FAIL checksum $name" >&2; exit 1; }
  mv "$OUT/$name.part" "$OUT/$name"
done <<'LIST'
a276c06c2b772adb50b86639d33c82824ff4c21d617feb78caea74c040b873f6 mediatek/WIFI_MT7961_patch_mcu_1_2_hdr.bin
b94217a951518a9c14095765f367bc5dd7698f2dc033941d6f18fc2ebd6a2ab9 mediatek/WIFI_RAM_CODE_MT7961_1.bin
5356256c3a361ce6a06165f67cb01b55aecaac0e2f8d2d9cbde6312c4cf1a91c mediatek/WIFI_MT7922_patch_mcu_1_1_hdr.bin
ae4dab06cc1849682e254fe97183ed093c51382baca9b3f8a00fd6809ab71884 mediatek/WIFI_RAM_CODE_MT7922_1.bin
67ff85f1a39d1a100a51abd8e2a26edd2f198d7052514b6b8981948b231e5016 mediatek/mt7925/WIFI_MT7925_PATCH_MCU_1_1_hdr.bin
329c0e27f780550789e4eba47452731b1723f69f9e67f525d0e50bf3cd2978ac mediatek/mt7925/WIFI_RAM_CODE_MT7925_1_1.bin
LIST
curl -sSfL --connect-timeout 20 -o "$OUT/LICENCE.mediatek" "$BASE/LICENCE.mediatek" || true
echo "[wifi.mt76.firmware] PASS dir=$OUT"
