#!/usr/bin/env bash
# Disposable UEFI boot/export/reboot rehearsal. Never opens the real Ventoy.
set -euo pipefail

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
job=$(cd -- "$here/.." && pwd)
work=$(cd -- "$job/.." && pwd)
iso="$job/x17-nouveau-r535-hdmi-kms-AUTO-6.13.8.iso"
img="$job/disposable-ventoy-hdmi.img"
vars="$job/OVMF_VARS-hdmi.fd"
serial="$job/qemu-serial-hdmi.log"
qlog="$job/qemu-hdmi.log"
root=
loopdev=
[[ -f $iso ]]
[[ -f $work/v8-agent/disposable-ventoy-v8.img ]]
[[ -f /usr/share/edk2/x64/OVMF_CODE.fd && -f /usr/share/edk2/x64/OVMF_VARS.fd ]]
cp -f --reflink=always "$work/v8-agent/disposable-ventoy-v8.img" "$img"
cp -f /usr/share/edk2/x64/OVMF_VARS.fd "$vars"

cleanup() {
  if [[ -n $root ]]; then udisksctl unmount -b "$root" >/dev/null 2>&1 || true; fi
  if [[ -n $loopdev ]]; then udisksctl loop-delete -b "$loopdev" >/dev/null 2>&1 || true; fi
}
trap cleanup EXIT

timeout 360 qemu-system-x86_64 \
  -machine q35,accel=kvm:tcg -m 3072 -smp 4 -no-reboot \
  -display none -serial "file:$serial" \
  -drive if=pflash,format=raw,readonly=on,file=/usr/share/edk2/x64/OVMF_CODE.fd \
  -drive if=pflash,format=raw,file="$vars" \
  -cdrom "$iso" \
  -device qemu-xhci \
  -drive if=none,id=ventoy,format=raw,file="$img" \
  -device usb-storage,drive=ventoy > "$qlog" 2>&1

setup=$(udisksctl loop-setup -f "$img")
loopdev=$(printf '%s\n' "$setup" | grep -o '/dev/loop[0-9]*' | head -1)
[[ -n $loopdev ]]
root="${loopdev}p1"
[[ $(blkid -s UUID -o value "$root") == 4E21-0000 ]]
[[ $(blkid -s LABEL -o value "$root") == Ventoy ]]
[[ $(blkid -s PARTUUID -o value "$root") == a1f12885-01 ]]
mount_output=$(udisksctl mount -b "$root" --options ro)
target=$(printf '%s\n' "$mount_output" | sed -n 's/.* at \(.*\)$/\1/p')
[[ -n $target ]]
capture_root="$target/x17-nouveau-535/captures"
mapfile -t dirs < <(find "$capture_root" -maxdepth 1 -type d -name 'hdmi-*' -printf '%T@ %p\n' | sort -nr | cut -d' ' -f2-)
[[ ${#dirs[@]} -ge 1 ]]
receipt="${dirs[0]}"
[[ -f $receipt/result.txt && -f $receipt/SHA256SUMS ]]
cat "$receipt/result.txt"
grep -Eq '^status=SKIP(_NO_GPU)?$' "$receipt/result.txt"
(cd "$receipt" && sha256sum -c SHA256SUMS) > "$job/qemu-hdmi-manifest-check.log"
sha256sum "$receipt/SHA256SUMS"
printf 'qemu_receipt=%s\n' "$receipt"
