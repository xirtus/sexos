#!/usr/bin/env bash
# Fetch the Realtek RTL8852C Wi-Fi firmware (rtw89) from linux-firmware, pinned
# to one commit and checked by SHA-256. Realtek's redistributable blobs
# (LICENCE.rtlwifi_firmware.txt): data files shipped beside SexOS, loaded by the
# driver at start, never linked into it.
# Usage: scripts/fetch_rtw_firmware.sh [out-dir]   (default target/rtw-firmware)
set -euo pipefail
ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$ROOT_DIR/target/rtw-firmware}"
COMMIT=69e51bb26f3fa3e118dd770f1962a93bed690dc1
BASE="https://gitlab.com/kernel-firmware/linux-firmware/-/raw/$COMMIT"
mkdir -p "$OUT"
while read -r sum name; do
  [ -n "$name" ] || continue
  if [ -f "$OUT/$name" ] && echo "$sum  $OUT/$name" | sha256sum -c --quiet - 2>/dev/null; then continue; fi
  for attempt in 1 2 3 4 5; do
    rc=0; curl -sSfL --connect-timeout 20 -o "$OUT/$name.part" "$BASE/rtw89/$name" || rc=$?
    [ "$rc" = 0 ] && break
    case "$rc" in 6|7|28) echo "[firmware.fetch] FAIL host unreachable rc=$rc" >&2; exit 1;; esac
    # GitLab answers 429 to bursts: back off and try again.
    [ "$attempt" = 5 ] && { echo "[wifi.rtw.firmware] FAIL fetch $name" >&2; exit 1; }
    sleep $((attempt * 4))
  done
  echo "$sum  $OUT/$name.part" | sha256sum -c --quiet - || { echo "[wifi.rtw.firmware] FAIL checksum $name" >&2; exit 1; }
  mv "$OUT/$name.part" "$OUT/$name"
done <<'LIST'
e05e704911ec5d6523e2951416290cc2189444d48a0420e637de6acf5bf21228 rtw8852c_fw.bin
95e4226f7a4c2a506a5ea2bb8b6247842dd12fc312639750881c5bfdec7bbec5 rtw8852c_fw-1.bin
b370e235c09816cde0ef466729a2c7b89fd8056a2a3fad8d1c1261026a57425f rtw8852c_fw-2.bin
LIST
curl -sSfL --connect-timeout 20 -o "$OUT/LICENCE.rtlwifi_firmware.txt" "$BASE/LICENCE.rtlwifi_firmware.txt" || true
echo "[wifi.rtw.firmware] PASS dir=$OUT"
