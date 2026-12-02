#!/usr/bin/env bash
# Unattended bounded x17 R535 startup, control, and 4 KiB VRAM copy capture.
set -u
mkdir -p /run/x17
exec 9>/run/x17/v6-auto.lock
flock -n 9 || exit 0
exec > >(tee -a /run/x17/v6-auto.log /dev/console) 2>&1
echo 'x17 v6 AUTO: bounded copy worker running'

finish() {
  echo "x17 v6 AUTO: $1; rebooting in 10 seconds"
  sync
  sleep 10
  reboot
  sleep 5
  reboot -f
}

physical=/dev/disk/by-partuuid/a1f12885-01
for ((i=0; i<30; i++)); do [[ -b $physical ]] && break; sleep 1; done
if [[ ! -b $physical || $(blkid -s UUID -o value "$physical" 2>/dev/null) != 4E21-0000 ||
      $(blkid -s LABEL -o value "$physical" 2>/dev/null) != Ventoy ||
      $(blkid -s TYPE -o value "$physical" 2>/dev/null) != exfat ]]; then
  finish 'Ventoy identity check failed; no export'
fi
physical=$(readlink -f "$physical")
parent=$(lsblk -ndo PKNAME "$physical")
[[ -n $parent && $(lsblk -ndo TRAN "/dev/$parent") == usb ]] ||
  finish 'Ventoy physical parent is not USB; no export'

target=/run/x17-ventoy
mkdir -p "$target"
if ! mount -t exfat -o rw "$physical" "$target"; then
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
        target=$existing; found=yes; break
      fi
      if mount -t exfat -o rw "$mapper" "$target"; then
        found=yes; break
      fi
    done
    [[ $found == yes ]] || finish 'Ventoy data mount failed; no export'
  fi
fi
[[ $(findmnt -rn -M "$target" -o OPTIONS) == *rw* ]] || finish 'Ventoy mount is read-only'
boot_id=$(cat /proc/sys/kernel/random/boot_id)
base="$target/x17-nouveau-535/captures"
out="$base/v6-$boot_id"
mkdir -p "$out" || finish 'v6 receipt directory failed'

# The validated v5 exporter preserves startup before the debugfs buffer reset.
gpu=absent
for ((i=0; i<45; i++)); do
  driver=$(readlink -f /sys/bus/pci/devices/0000:01:00.0/driver 2>/dev/null || true)
  if [[ ${driver##*/} == nouveau ]]; then gpu=nouveau_bound; break; fi
  [[ -e /sys/bus/pci/devices/0000:01:00.0 ]] && gpu=present_no_nouveau_bind
  sleep 1
done
sleep 5
mount -t debugfs debugfs /sys/kernel/debug 2>/dev/null || true
modprobe nouveau 2>&1 || true
startup=failed
if timeout 90 bash /opt/x17/v5/export.sh "$target" \
    /opt/x17/v6/build-provenance.txt > "$out/startup-export.log" 2>&1; then
  startup=$(tail -1 "$out/startup-export.log")
fi
echo "x17 v6 AUTO: startup=$startup gpu=$gpu"

{
  echo "boot_id=$boot_id"
  echo "kernel=$(uname -r)"
  echo "physical=$physical"
  echo "mounted=$(findmnt -rn -M "$target" -o SOURCE)"
  echo "gpu_state=$gpu"
  echo "startup_receipt=$startup"
  echo "startup_manifest_sha256=$(sha256sum "$startup/SHA256SUMS" 2>/dev/null | cut -d' ' -f1)"
  echo "probe_source_sha256=$(sha256sum /opt/x17/v6/device-local-roundtrip.c | cut -d' ' -f1)"
  echo "probe_binary_sha256=$(sha256sum /opt/x17/v6/device-local-roundtrip | cut -d' ' -f1)"
  echo "nvk_package_sha256=$(sha256sum /opt/x17/vulkan-nouveau-25.0.3.pkg.tar.zst | cut -d' ' -f1)"
  echo "nouveau_module_sha256=$(sha256sum "$(modinfo -F filename nouveau)" | cut -d' ' -f1)"
  echo 'control_command=timeout 25s env VK_DRIVER_FILES=<staged-nvk-icd> /opt/x17/v6/device-local-roundtrip --no-copy'
  echo 'copy_command=timeout 25s env VK_DRIVER_FILES=<staged-nvk-icd> /opt/x17/v6/device-local-roundtrip'
} > "$out/receipt.txt"
cat /proc/cmdline > "$out/cmdline.txt"
lspci -nnk -s 01:00.0 > "$out/lspci.txt" 2>&1 || true
modinfo nouveau > "$out/driver.txt" 2>&1 || true

arm=/sys/kernel/debug/nouveau_r535_copy_arm_v6
snapshot=/sys/kernel/debug/nouveau_r535_boot_v5
phase() {
  local name=$1 mode=$2 rc
  echo 1 > "$arm" || return 1
  if [[ $mode == no-copy ]]; then
    timeout 25s env VK_DRIVER_FILES="$icd" /opt/x17/v6/device-local-roundtrip \
      --no-copy > "$out/$name.log" 2>&1
    rc=$?
  else
    timeout 25s env VK_DRIVER_FILES="$icd" /opt/x17/v6/device-local-roundtrip \
      > "$out/$name.log" 2>&1
    rc=$?
  fi
  echo 0 > "$arm" || true
  dd if="$snapshot" of="$out/$name.bin" bs=65537 count=1 iflag=fullblock status=none || true
  python3 /opt/x17/v6/decode.py "$out/$name.bin" > "$out/$name.json" 2> "$out/$name.decode-error" || true
  printf '%s\n' "$rc" > "$out/$name.exit"
  echo "$name exit=$rc bytes=$(wc -c < "$out/$name.bin")" | tee -a "$out/receipt.txt"
  return "$rc"
}

status=SKIP
reason=no_gpu_or_startup_export
render=no
for node in /sys/bus/pci/devices/0000:01:00.0/drm/renderD*; do
  [[ -e $node && -e /dev/dri/$(basename "$node") ]] && render=yes && break
done
printf 'render_node_ready=%s\ncopy_arm_present=%s\n' "$render" "$([[ -w $arm ]] && echo yes || echo no)" \
  >> "$out/receipt.txt"
if [[ $startup == "$target"/x17-nouveau-535/captures/v5-* &&
      $gpu == nouveau_bound && $render == yes &&
      -w $arm && -r $snapshot ]]; then
  pkg=/opt/x17/vulkan-nouveau-25.0.3.pkg.tar.zst
  if [[ $(sha256sum "$pkg" | cut -d' ' -f1) == 8ae50cf7359cb85f2ee2734b971fa2d95ab92d6399619b2c27c43fbc3748202a ]]; then
    stage=$(mktemp -d /tmp/x17-v6-nvk.XXXXXXXX)
    if bsdtar -xf "$pkg" -C "$stage" usr/lib/libvulkan_nouveau.so \
         usr/share/vulkan/icd.d/nouveau_icd.x86_64.json; then
      lib="$stage/usr/lib/libvulkan_nouveau.so"
      sed "s|/usr/lib/libvulkan_nouveau.so|$lib|" \
        "$stage/usr/share/vulkan/icd.d/nouveau_icd.x86_64.json" > "$stage/nouveau_icd.json"
      icd="$stage/nouveau_icd.json"
      if ldd "$lib" > "$out/nvk-ldd.txt" 2>&1 && ! grep -q 'not found' "$out/nvk-ldd.txt"; then
        status=FAIL
        reason=probe_or_capture_failed
        phase control no-copy || true
        phase copy copy || true
        if [[ $(cat "$out/control.exit" 2>/dev/null) == 0 &&
              $(cat "$out/copy.exit" 2>/dev/null) == 0 ]] &&
           grep -Fq 'mode=no-copy' "$out/control.log" 2>/dev/null &&
           grep -Fq 'full_byte_match=yes' "$out/control.log" 2>/dev/null &&
           grep -Fq 'fence_result=0' "$out/control.log" 2>/dev/null &&
           grep -Fq 'mode=copy' "$out/copy.log" 2>/dev/null &&
           grep -Fq 'full_byte_match=yes' "$out/copy.log" 2>/dev/null &&
           grep -Fq 'fence_result=0' "$out/copy.log" 2>/dev/null &&
           grep -Fq 'device_local_memory_type=' "$out/copy.log" 2>/dev/null; then
          status=BEHAVIOR_PASS
          reason=copy_completed_trace_requires_review
          if python3 - "$out/control.json" "$out/copy.json" > "$out/trace-status.txt" <<'PY'
import json
import sys
for name, path in zip(('control', 'copy'), sys.argv[1:]):
    data = json.load(open(path))
    kinds = [r['kind'] for r in data['records']]
    requests = kinds.count('request')
    replies = kinds.count('reply')
    print(f'{name}_records={len(kinds)} {name}_requests={requests} '
          f'{name}_replies={replies} {name}_dropped={data["dropped_records"]} '
          f'{name}_truncated={data["truncated_records"]}')
    if data['dropped_records'] or data['truncated_records'] or not requests or not replies:
        raise SystemExit(1)
PY
          then
            status=PASS
            reason=verified_copy_and_bounded_rpc
          fi
        fi
      else
        reason=nvk_dependency_missing
      fi
    else
      reason=nvk_extract_failed
    fi
    rm -rf -- "$stage"
  else
    reason=nvk_package_hash_mismatch
  fi
fi
printf 'status=%s\nreason=%s\n' "$status" "$reason" > "$out/result.txt"
dmesg | tail -c 16777216 > "$out/dmesg-last16MiB.txt"
cp /opt/x17/v6/build-provenance.txt "$out/build-provenance.txt"
cp /run/x17/v6-auto.log "$out/worker.log" 2>/dev/null || true
(cd "$out" && find . -maxdepth 1 -type f ! -name SHA256SUMS -print0 | sort -z \
    | xargs -0 sha256sum > SHA256SUMS)
if ! (cd "$out" && sha256sum -c SHA256SUMS); then
  status=FAIL
  reason=manifest_verification_failed
  printf 'status=%s\nreason=%s\n' "$status" "$reason" > "$out/result.txt"
  printf 'Initial manifest verification failed.\n' > "$out/manifest-failure.txt"
  (cd "$out" && find . -maxdepth 1 -type f ! -name SHA256SUMS -print0 | sort -z \
      | xargs -0 sha256sum > SHA256SUMS)
  (cd "$out" && sha256sum -c SHA256SUMS) || true
fi
finish "result=$status reason=$reason receipt=$out"
