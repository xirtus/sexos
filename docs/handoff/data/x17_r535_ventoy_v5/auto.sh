#!/usr/bin/env bash
# One bounded R535 startup snapshot, exported to the verified Ventoy USB.
set -u
mkdir -p /run/x17
exec 9>/run/x17/v5-auto.lock
flock -n 9 || exit 0
exec > >(tee -a /run/x17/v5-auto.log /dev/console) 2>&1
echo 'x17 v5 AUTO: startup capture worker running'

finish() {
  echo "x17 v5 AUTO: $1; rebooting in 10 seconds"
  sync
  sleep 10
  reboot
  sleep 5
  reboot -f
}

dev=/dev/disk/by-partuuid/a1f12885-01
for ((i=0; i<30; i++)); do
  [[ -b $dev ]] && break
  sleep 1
done
if [[ ! -b $dev || $(blkid -s UUID -o value "$dev" 2>/dev/null) != 4E21-0000 ||
      $(blkid -s LABEL -o value "$dev" 2>/dev/null) != Ventoy ||
      $(blkid -s TYPE -o value "$dev" 2>/dev/null) != exfat ]]; then
  finish 'Ventoy identity check failed; no export'
fi

target=/run/x17-ventoy
mkdir -p "$target"
if ! mount -t exfat -o rw "$dev" "$target"; then
  physical=$(readlink -f "$dev")
  existing=$(findmnt -rn -S "$physical" -o TARGET | head -1)
  if [[ -n $existing ]] && mount -o remount,rw "$physical" "$existing"; then
    target=$existing
  else
    found=no
    for mapper in /dev/mapper/*; do
      [[ -b $mapper ]] || continue
      [[ $(blkid -s UUID -o value "$mapper" 2>/dev/null) == 4E21-0000 &&
         $(blkid -s LABEL -o value "$mapper" 2>/dev/null) == Ventoy &&
         $(blkid -s TYPE -o value "$mapper" 2>/dev/null) == exfat ]] || continue
      existing=$(findmnt -rn -S "$mapper" -o TARGET | head -1)
      if [[ -n $existing ]] && mount -o remount,rw "$mapper" "$existing"; then
        target=$existing
        found=yes
        break
      fi
      if mount -t exfat -o rw "$mapper" "$target"; then
        found=yes
        break
      fi
    done
    [[ $found == yes ]] || finish 'Ventoy data mount failed; no export'
  fi
fi

# The startup trace is in a fixed 64 KiB kernel buffer. Give Nouveau time to
# settle after the live hooks start, including its four-second GSP timeout.
gpu=absent
for ((i=0; i<45; i++)); do
  driver=$(readlink -f /sys/bus/pci/devices/0000:01:00.0/driver 2>/dev/null || true)
  if [[ ${driver##*/} == nouveau ]]; then
    gpu=nouveau_bound
    break
  fi
  [[ -e /sys/bus/pci/devices/0000:01:00.0 ]] && gpu=present_no_nouveau_bind
  sleep 1
done
sleep 5
mount -t debugfs debugfs /sys/kernel/debug 2>/dev/null || true
modprobe nouveau 2>&1 || true
echo "x17 v5 AUTO: gpu=$gpu; exporting bounded snapshot"
export_log=/run/x17/v5-export.log
if timeout 90 bash /opt/x17/v5/export.sh "$target" \
    /opt/x17/v5/build-provenance.txt >"$export_log" 2>&1; then
  cat "$export_log"
  receipt=$(tail -1 "$export_log")
  if [[ -d $receipt && $receipt == "$target"/x17-nouveau-535/captures/v5-* ]]; then
    {
      echo 'auto_export=success'
      echo "gpu_state=$gpu"
      echo "boot_id=$(cat /proc/sys/kernel/random/boot_id)"
      echo "receipt=$receipt"
    } > "$receipt/auto-status.txt"
    (cd "$receipt" && sha256sum auto-status.txt >> SHA256SUMS && sha256sum -c SHA256SUMS) || \
      finish 'export manifest recheck failed'
    finish "receipt verified at $receipt"
  fi
fi
cat "$export_log" 2>/dev/null || true
failure="$target/x17-nouveau-535/auto-failure-$(cat /proc/sys/kernel/random/boot_id).txt"
mkdir -p "$(dirname "$failure")"
{
  echo 'auto_export=failed'
  echo "gpu_state=$gpu"
  cat "$export_log" 2>/dev/null || true
  dmesg | tail -200
} > "$failure"
finish "export failed; diagnostic at $failure"
