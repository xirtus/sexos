#!/usr/bin/env bash
# Dedicated powered-HDMI R535/Nouveau x17 oracle.
set -u
mkdir -p /run/x17
exec 9>/run/x17/hdmi-auto.lock
flock -n 9 || exit 0
exec > >(tee -a /run/x17/hdmi-auto.log /dev/console) 2>&1
status=FAIL
reason=preflight
out=
probe_pid=
probe_out=
hdmi=/sys/kernel/debug/nouveau_r535_hdmi_v1
hdmi_arm=/sys/kernel/debug/nouveau_r535_hdmi_arm_v1
rpc=/sys/kernel/debug/nouveau_r535_boot_v5
rpc_arm=/sys/kernel/debug/nouveau_r535_copy_arm_v6

manifest() {
  [[ -n $out && -d $out ]] || return 0
  cp /run/x17/hdmi-auto.log "$out/worker.log" 2>/dev/null || true
  printf 'status=%s\nreason=%s\n' "$status" "$reason" > "$out/result.txt"
  (cd "$out" && find . -type f ! -name SHA256SUMS ! -name manifest-check.txt -print0 |
    sort -z | xargs -0 sha256sum > SHA256SUMS)
  (cd "$out" && sha256sum -c SHA256SUMS > manifest-check.txt) || {
    status=FAIL
    reason=manifest_verification_failed
    printf 'status=%s\nreason=%s\n' "$status" "$reason" > "$out/result.txt"
    (cd "$out" && find . -type f ! -name SHA256SUMS ! -name manifest-check.txt -print0 |
      sort -z | xargs -0 sha256sum > SHA256SUMS)
  }
  sync
}
finish() {
  echo "x17 HDMI AUTO: status=$status reason=$reason"
  [[ -n $probe_pid ]] && kill "$probe_pid" 2>/dev/null || true
  if [[ -n $out ]]; then
    if [[ -n $probe_out && -f $probe_out/probe.txt ]]; then
      cp "$probe_out/probe.txt" "$out/probe.txt" 2>/dev/null || true
    fi
    dmesg | tail -c 16777216 > "$out/dmesg-last16MiB.txt" 2>/dev/null || true
    manifest
  fi
  echo 'x17 HDMI AUTO: exporting complete; rebooting in 10 seconds'
  sleep 10
  reboot
  sleep 5
  reboot -f
  exit 1
}
fail() { status=FAIL; reason=$1; finish; }
now_ns() { python3 -c 'import time; print(time.monotonic_ns())'; }
wait_file() {
  local path=$1 bad=$2 i
  for ((i=0;i<400;i++)); do
    [[ -n $bad && -e $bad ]] && return 2
    [[ -e /run/x17/hdmi-probe/no-connectors ]] && return 2
    [[ -e /run/x17/hdmi-probe/unsupported ]] && return 2
    [[ -e $path ]] && return 0
    [[ -n $probe_pid ]] && kill -0 "$probe_pid" 2>/dev/null || return 3
    sleep 0.1
  done
  return 1
}

physical=/dev/disk/by-partuuid/a1f12885-01
for ((i=0;i<30;i++)); do [[ -b $physical ]] && break; sleep 1; done
if [[ ! -b $physical || $(blkid -s UUID -o value "$physical" 2>/dev/null) != 4E21-0000 ||
      $(blkid -s LABEL -o value "$physical" 2>/dev/null) != Ventoy ||
      $(blkid -s TYPE -o value "$physical" 2>/dev/null) != exfat ]]; then
  fail ventoy_identity_failed
fi
physical=$(readlink -f "$physical")
parent=$(lsblk -ndo PKNAME "$physical")
[[ -n $parent && $(lsblk -ndo TRAN "/dev/$parent") == usb ]] || fail ventoy_not_usb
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
      if mount -t exfat -o rw "$mapper" "$target"; then found=yes; break; fi
    done
    [[ $found == yes ]] || fail ventoy_mount_failed
  fi
fi
[[ $(findmnt -rn -M "$target" -o OPTIONS) == *rw* ]] || fail ventoy_not_writable

boot_id=$(cat /proc/sys/kernel/random/boot_id)
out="$target/x17-nouveau-535/captures/hdmi-$boot_id"
mkdir -p "$out" || fail result_directory_failed
{
  echo "boot_id=$boot_id"
  echo "physical=$physical"
  echo "mounted=$(findmnt -rn -M "$target" -o SOURCE)"
  echo "partuuid=$(blkid -s PARTUUID -o value "$physical")"
  echo "uuid=$(blkid -s UUID -o value "$physical")"
  echo "kernel=$(uname -r)"
  echo "worker_source_sha256=$(sha256sum /opt/x17/hdmi/auto-hdmi.sh | cut -d' ' -f1)"
  echo "probe_source_sha256=$(sha256sum /opt/x17/hdmi/kms_two_pattern.c | cut -d' ' -f1)"
  echo "probe_binary_sha256=$(sha256sum /opt/x17/hdmi/kms_two_pattern | cut -d' ' -f1)"
  echo "capture_checker_sha256=$(sha256sum /opt/x17/hdmi/check_capture.py | cut -d' ' -f1)"
  echo "hdmi_decoder_sha256=$(sha256sum /opt/x17/hdmi/decode_hdmi.py | cut -d' ' -f1)"
  echo "rpc_decoder_sha256=$(sha256sum /opt/x17/hdmi/decode_rpc.py | cut -d' ' -f1)"
  echo "nouveau_module_sha256=$(sha256sum "$(modinfo -F filename nouveau)" 2>/dev/null | cut -d' ' -f1)"
  echo "module_vermagic=$(modinfo -F vermagic nouveau 2>/dev/null)"
  echo "module_signature=$(modinfo -F sig_id nouveau 2>/dev/null)"
  echo "gsp_535_113_01_sha256=$(sha256sum /usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst 2>/dev/null | cut -d' ' -f1)"
  echo "phase_order=startup idle-connected first-modeset flip2"
  echo "visible_pixels=UNOBSERVED_requires_external_confirmation"
} > "$out/receipt.txt"
cp /opt/x17/hdmi/build-provenance.txt "$out/build-provenance.txt" 2>/dev/null || true
cat /proc/cmdline > "$out/cmdline.txt"
lspci -nnk -s 01:00.0 > "$out/lspci.txt" 2>&1 || true
modinfo nouveau > "$out/driver.txt" 2>&1 || true
mount -t debugfs debugfs /sys/kernel/debug 2>/dev/null || true

gpu=absent
for ((i=0;i<45;i++)); do
  driver=$(readlink -f /sys/bus/pci/devices/0000:01:00.0/driver 2>/dev/null || true)
  if [[ $(basename "$driver") == nouveau ]]; then gpu=nouveau_bound; break; fi
  [[ -e /sys/bus/pci/devices/0000:01:00.0 ]] && gpu=present_wrong_driver
  sleep 1
done
echo "gpu_state=$gpu" >> "$out/receipt.txt"
if [[ $gpu != nouveau_bound ]]; then
  status=SKIP
  reason=SKIP_NO_GPU
  [[ $gpu == present_wrong_driver ]] && status=FAIL && reason=wrong_gpu_driver
  finish
fi
[[ -r $hdmi && -w $hdmi_arm && -r $rpc && -w $rpc_arm ]] || fail recorder_missing
module_actual=$(sha256sum "$(modinfo -F filename nouveau)" | cut -d' ' -f1)
module_expected=$(cat /opt/x17/hdmi/module.sha256 2>/dev/null || true)
[[ -n $module_expected && $module_actual == "$module_expected" ]] || fail module_hash_mismatch
firmware_actual=$(sha256sum /usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst | cut -d' ' -f1)
[[ $firmware_actual == 7f399b28387c6d02a1e5b56a02f0cbc01f5c39939bc61a4b79f97799dc0631c4 ]] || fail firmware_hash_mismatch
card=
for entry in /sys/bus/pci/devices/0000:01:00.0/drm/card*; do
  [[ -d $entry && -e /dev/dri/$(basename "$entry") ]] && card=/dev/dri/$(basename "$entry") && break
done
[[ -n $card ]] || fail gpu_card_missing
echo "card=$card" >> "$out/receipt.txt"
[[ " $(cat /proc/cmdline) " == *" nouveau.modeset=1 "* ]] || fail kms_boot_profile_disabled

phase_snapshot() {
  local phase=$1 dir="$out/$1" rc=0 gate=0
  mkdir -p "$dir"
  echo 0 > "$hdmi_arm" || rc=1
  echo 0 > "$rpc_arm" || rc=1
  cat "$hdmi" > "$dir/hdmi.bin" || rc=1
  cat "$rpc" > "$dir/rpc.bin" || rc=1
  python3 /opt/x17/hdmi/check_capture.py hdmi "$dir/hdmi.bin" "$dir/hdmi-status.json" > "$dir/hdmi-check.log" 2>&1 || rc=1
  python3 /opt/x17/hdmi/check_capture.py rpc "$dir/rpc.bin" "$dir/rpc-status.json" > "$dir/rpc-check.log" 2>&1 || rc=1
  python3 /opt/x17/hdmi/decode_hdmi.py "$dir/hdmi.bin" > "$dir/hdmi.json" 2> "$dir/hdmi-decode-error.txt" || rc=1
  python3 /opt/x17/hdmi/decode_rpc.py "$dir/rpc.bin" > "$dir/rpc.json" 2> "$dir/rpc-decode-error.txt" || rc=1
  if [[ $phase == first-modeset || $phase == flip2 ]]; then
    python3 - "$dir/hdmi.json" "$phase" > "$dir/producer-gate.txt" <<'PY' || gate=1
import json, sys
data=json.load(open(sys.argv[1]))
events=data.get('events', [])
core=[e for e in events if e['kind']=='push' and e['class']==0xc67d]
window=[e for e in events if e['kind']=='push' and e['class']==0xc67e]
fe=[e for e in events if e['kind']=='fe']
ntfy=[e for e in events if e['kind']=='notifier']
print(f"phase={sys.argv[2]} c67d_push={len(core)} c67e_push={len(window)} fe={len(fe)} notifier={len(ntfy)}")
if sys.argv[2]=='first-modeset' and not core:
    raise SystemExit('missing raw C67D core producer')
if sys.argv[2]=='flip2' and not window:
    raise SystemExit('missing raw C67E window producer')
PY
  fi
  echo "phase=$phase snapshot_rc=$rc end_monotonic_ns=$(now_ns)" > "$dir/phase.txt"
  (cd "$dir" && find . -type f ! -name SHA256SUMS ! -name manifest-check.txt -print0 |
    sort -z | xargs -0 sha256sum > SHA256SUMS)
  (cd "$dir" && sha256sum -c SHA256SUMS > manifest-check.txt) || rc=1
  sync
  [[ $gate == 0 ]] || fail "$(printf '%s_display_push_missing' "$phase")"
  [[ $rc == 0 ]] || fail "$(printf '%s_capture_loss_or_export' "$phase")"
}
phase_arm() {
  local dir="$out/$1"
  mkdir -p "$dir"
  echo "phase=$1 start_monotonic_ns=$(now_ns)" > "$dir/start.txt"
  echo 1 > "$hdmi_arm" || fail "$(printf '%s_hdmi_arm_failed' "$1")"
  echo 1 > "$rpc_arm" || fail "$(printf '%s_rpc_arm_failed' "$1")"
}

mkdir -p "$out/startup"
cat "$hdmi" > "$out/startup/hdmi.bin" || fail startup_hdmi_read_failed
cat "$rpc" > "$out/startup/rpc.bin" || fail startup_rpc_read_failed
python3 /opt/x17/hdmi/check_capture.py hdmi "$out/startup/hdmi.bin" "$out/startup/hdmi-status.json" || fail startup_hdmi_loss
python3 /opt/x17/hdmi/check_capture.py rpc "$out/startup/rpc.bin" "$out/startup/rpc-status.json" || fail startup_rpc_loss
python3 /opt/x17/hdmi/decode_hdmi.py "$out/startup/hdmi.bin" > "$out/startup/hdmi.json" 2> "$out/startup/hdmi-decode-error.txt" || fail startup_hdmi_decode
python3 /opt/x17/hdmi/decode_rpc.py "$out/startup/rpc.bin" > "$out/startup/rpc.json" 2> "$out/startup/rpc-decode-error.txt" || fail startup_rpc_decode
(cd "$out/startup" && find . -type f ! -name SHA256SUMS -print0 |
  sort -z | xargs -0 sha256sum > SHA256SUMS)

fifo=/run/x17/hdmi-probe.fifo
probe_out=/run/x17/hdmi-probe
rm -f "$fifo"
mkdir -p "$probe_out"
mkfifo "$fifo" || fail fifo_failed
phase_arm idle-connected
printf '%s\n' "timeout 300 /opt/x17/hdmi/kms_two_pattern $card $fifo $probe_out" > "$out/idle-connected/command.txt"
timeout 300 /opt/x17/hdmi/kms_two_pattern "$card" "$fifo" "$probe_out" > "$out/probe-stdout.txt" 2>&1 &
probe_pid=$!
if ! wait_file "$probe_out/ready" "$probe_out/no-sink"; then
  if [[ -e $probe_out/no-sink ]]; then status=SKIP; reason=SKIP_NO_SINK
  elif [[ -e $probe_out/no-connectors ]]; then status=SKIP; reason=SKIP_NO_CONNECTORS
  elif [[ -e $probe_out/unsupported ]]; then status=SKIP; reason=SKIP_NO_1080P60
  else status=FAIL; reason=probe_not_ready; fi
  cp "$probe_out/probe.txt" "$out/probe.txt" 2>/dev/null || true
  phase_snapshot idle-connected
  finish
fi
cp "$probe_out/edid.bin" "$out/edid.bin" || fail edid_missing
echo "edid_bytes=$(wc -c < "$out/edid.bin")" >> "$out/receipt.txt"
echo "edid_sha256=$(sha256sum "$out/edid.bin" | cut -d' ' -f1)" >> "$out/receipt.txt"
phase_snapshot idle-connected

phase_arm first-modeset
printf '%s\n' "FIFO command FIRST to persistent KMS probe; drmModeSetCrtc 1920x1080" > "$out/first-modeset/command.txt"
timeout 5 sh -c 'printf "FIRST\n" > "$1"' _ "$fifo" || fail first_command_failed
wait_file "$probe_out/first.done" "$probe_out/first.failed" || fail first_modeset_failed_or_timed_out
phase_snapshot first-modeset

phase_arm flip2
printf '%s\n' "FIFO command FLIP to same persistent KMS probe; drmModePageFlip to second pattern" > "$out/flip2/command.txt"
timeout 5 sh -c 'printf "FLIP\n" > "$1"' _ "$fifo" || fail flip_command_failed
wait_file "$probe_out/flip.done" "$probe_out/flip.failed" || fail flip_failed_or_timed_out
phase_snapshot flip2

timeout 5 sh -c 'printf "QUIT\n" > "$1"' _ "$fifo" || true
wait "$probe_pid" || fail probe_exit_nonzero
probe_pid=
cp "$probe_out/probe.txt" "$out/probe.txt" || fail probe_log_missing
[[ $(cat "$probe_out/finished" 2>/dev/null) == DRM_SEQUENCE_PASS ]] || fail probe_sequence_incomplete
status=CAPTURE_INCOMPLETE
reason=visible_pixels_not_externally_confirmed
finish
