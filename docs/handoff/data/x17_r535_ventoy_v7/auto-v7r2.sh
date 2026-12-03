#!/usr/bin/env bash
# Unattended bounded R535 RPC, EXEC, NVK push and CPU GPFIFO/USERD capture.
set -u
mkdir -p /run/x17
exec 9>/run/x17/v7-auto.lock
flock -n 9 || exit 0
exec > >(tee -a /run/x17/v7-auto.log /dev/console) 2>&1
echo 'x17 v7 AUTO: bounded command worker running'

finish() {
  echo "x17 v7 AUTO: $1; rebooting in 10 seconds"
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
out="$base/v7-$boot_id"
mkdir -p "$out" || finish 'v7 receipt directory failed'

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
    /opt/x17/v7/build-provenance.txt > "$out/startup-export.log" 2>&1; then
  startup=$(tail -1 "$out/startup-export.log")
fi
echo "x17 v7 AUTO: startup=$startup gpu=$gpu"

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
  echo "exec_interposer_sha256=$(sha256sum /opt/x17/v7/libexec_capture.so | cut -d' ' -f1)"
  echo "v7_wrapper_sha256=$(sha256sum /opt/x17/v7/run_probe.sh | cut -d' ' -f1)"
  echo "nvk_package_sha256=$(sha256sum /opt/x17/vulkan-nouveau-25.0.3.pkg.tar.zst | cut -d' ' -f1)"
  echo "nouveau_module_sha256=$(sha256sum "$(modinfo -F filename nouveau)" | cut -d' ' -f1)"
  echo 'control_command=X17_REQUIRE_GPFIFO=1 /opt/x17/v7/run_probe.sh /opt/x17/v6/device-local-roundtrip <staged-nvk-icd> /opt/x17/v7/libexec_capture.so <out>/control control'
  echo 'copy_command=X17_REQUIRE_GPFIFO=1 /opt/x17/v7/run_probe.sh /opt/x17/v6/device-local-roundtrip <staged-nvk-icd> /opt/x17/v7/libexec_capture.so <out>/copy copy'
} > "$out/receipt.txt"
cat /proc/cmdline > "$out/cmdline.txt"
lspci -nnk -s 01:00.0 > "$out/lspci.txt" 2>&1 || true
modinfo nouveau > "$out/driver.txt" 2>&1 || true

arm=/sys/kernel/debug/nouveau_r535_copy_arm_v6
snapshot=/sys/kernel/debug/nouveau_r535_boot_v5
phase() {
  local name=$1 mode=$2 rc
  mkdir -p "$out/$name"
  if ! echo 1 > "$arm"; then
    printf '2\n' > "$out/$name.exit"
    return 2
  fi
  if X17_REQUIRE_GPFIFO=1 /opt/x17/v7/run_probe.sh \
      /opt/x17/v6/device-local-roundtrip "$icd" \
      /opt/x17/v7/libexec_capture.so "$out/$name" "$mode" \
      > "$out/$name.worker.log" 2>&1; then
    rc=0
  else
    rc=$?
  fi
  echo 0 > "$arm" || true
  dd if="$snapshot" of="$out/$name.bin" bs=65537 count=1 iflag=fullblock status=none || rc=3
  python3 /opt/x17/v6/decode.py "$out/$name.bin" > "$out/$name.json" 2> "$out/$name.decode-error" || rc=4
  if python3 - "$out/$name.json" > "$out/$name.rpc-status.txt" 2> "$out/$name.rpc-error.txt" <<'PY'
import json
import sys
data = json.load(open(sys.argv[1]))
kinds = [record['kind'] for record in data['records']]
requests, replies = kinds.count('request'), kinds.count('reply')
print(f'records={len(kinds)} requests={requests} replies={replies} '
      f'dropped={data["dropped_records"]} truncated={data["truncated_records"]}')
if not requests or not replies or data['dropped_records'] or data['truncated_records']:
    raise SystemExit(1)
PY
  then
    :
  elif [[ $rc -eq 0 ]]; then
    rc=5
  fi
  printf '%s\n' "$rc" > "$out/$name.exit"
  if ! (cd "$out" || exit 1
      { find "$name" -type f -print0
        printf '%s\0' "$name.bin" "$name.json" "$name.decode-error" \
          "$name.rpc-status.txt" "$name.rpc-error.txt" "$name.exit" \
          "$name.worker.log"
      } | sort -z | xargs -0 sha256sum > "$name.phase-SHA256SUMS"
      sha256sum -c "$name.phase-SHA256SUMS" > "$name.phase-verify.txt"); then
    rc=6
    printf '%s\n' "$rc" > "$out/$name.exit"
  fi
  echo "$name exit=$rc rpc_bytes=$(wc -c < "$out/$name.bin")" | tee -a "$out/receipt.txt"
  return "$rc"
}

# Isolate each added capture mechanism before requiring their combined trace.
# Each phase has its own bounded RPC window and output; stop at the first failure.
diagnostic_phase() {
  local name=$1 mode=$2 feature=$3 rc=0
  local dir="$out/$name"
  local -a args=() cmd=(timeout 25s env "VK_DRIVER_FILES=$icd")
  [[ $mode == control ]] && args=(--no-copy)
  mkdir -p "$dir"
  case $feature in
    baseline) ;;
    interposer)
      cmd+=("X17_EXEC_TRACE=$dir/exec.txt" "LD_PRELOAD=/opt/x17/v7/libexec_capture.so") ;;
    push_dump) cmd+=(NVK_DEBUG=push_dump) ;;
    *) return 2 ;;
  esac
  printf '%q ' "${cmd[@]}" /opt/x17/v6/device-local-roundtrip "${args[@]}" > "$dir/command.txt"
  printf '\n' >> "$dir/command.txt"
  echo 1 > "$arm" || return 2
  "${cmd[@]}" /opt/x17/v6/device-local-roundtrip "${args[@]}" 2>&1 | \
    python3 /opt/x17/v7/bound_stream.py "$dir/output.txt" \
      "$dir/stream.json" --limit 524288
  local -a pipeline=("${PIPESTATUS[@]}")
  [[ ${pipeline[0]} == 0 && ${pipeline[1]} == 0 ]] || rc=1
  echo 0 > "$arm" || rc=2
  dd if="$snapshot" of="$dir/rpc.bin" bs=65537 count=1 iflag=fullblock status=none || rc=3
  python3 /opt/x17/v6/decode.py "$dir/rpc.bin" > "$dir/rpc.json" 2> "$dir/decode-error.txt" || rc=4
  if ! python3 - "$dir/rpc.json" "$dir/stream.json" > "$dir/trace-status.txt" <<'PY'
import json, sys
rpc = json.load(open(sys.argv[1]))
stream = json.load(open(sys.argv[2]))
kinds = [r['kind'] for r in rpc['records']]
print(f"records={len(kinds)} requests={kinds.count('request')} replies={kinds.count('reply')} "
      f"dropped={rpc['dropped_records']} truncated={rpc['truncated_records']} "
      f"stream_dropped={stream['dropped_bytes']} stream_truncated={stream['truncated']}")
if (not kinds.count('request') or not kinds.count('reply') or
    rpc['dropped_records'] or rpc['truncated_records'] or
    stream['dropped_bytes'] or stream['truncated']):
    raise SystemExit(1)
PY
  then rc=5; fi
  grep -Fq 'full_byte_match=yes' "$dir/output.txt" || rc=6
  grep -Fq 'fence_result=0' "$dir/output.txt" || rc=6
  if [[ $feature == interposer && ! -s $dir/exec.txt ]]; then rc=7; fi
  if [[ $feature == interposer && $mode == copy ]] &&
     ! grep -q '^E ' "$dir/exec.txt"; then rc=8; fi
  printf '%s\n' "$rc" > "$dir/exit.txt"
  echo "$name exit=$rc feature=$feature mode=$mode rpc_bytes=$(wc -c < "$dir/rpc.bin")" | tee -a "$out/receipt.txt"
  return "$rc"
}

status=SKIP
reason=no_gpu_or_startup_export
render=no
for node in /sys/bus/pci/devices/0000:01:00.0/drm/renderD*; do
  [[ -e $node && -e /dev/dri/$(basename "$node") ]] && render=yes && break
done
printf 'render_node_ready=%s\ncopy_arm_present=%s\ngpfifo_arm_present=%s\n' "$render" "$([[ -w $arm ]] && echo yes || echo no)" "$([[ -w /sys/kernel/debug/nouveau_r535_gpfifo_arm_v7 ]] && echo yes || echo no)" \
  >> "$out/receipt.txt"
tools_ready=no
if [[ -x /opt/x17/v7/run_probe.sh && -r /opt/x17/v7/libexec_capture.so &&
      -x /opt/x17/v6/device-local-roundtrip &&
      $(sha256sum /opt/x17/v7/run_probe.sh | cut -d' ' -f1) == ca19051ecaacfaca1f706fa231d4a64465d2e197cb80e9aeae865cdad3088b29 &&
      $(sha256sum /opt/x17/v7/libexec_capture.so | cut -d' ' -f1) == 39635fe50e180430a0b417678dc401f8c823adae1478e96960ef0a775c96289c &&
      $(sha256sum /opt/x17/v6/device-local-roundtrip | cut -d' ' -f1) == 1e4fe59700fa3270363f49d878d15fa27e090f5ab3a51c4dbb2415b82b97a997 &&
      $(sha256sum "$(modinfo -F filename nouveau)" | cut -d' ' -f1) == bfa7baeb964a35303555a2ff15eb7b4d8905e09ecd3bb592f2a39d8e2604a452 ]]; then
  tools_ready=yes
fi
printf 'worker_tools_ready=%s\nwrapper_executable=%s\n' "$tools_ready" "$([[ -x /opt/x17/v7/run_probe.sh ]] && echo yes || echo no)" >> "$out/receipt.txt"
if [[ $tools_ready != yes ]]; then
  status=FAIL
  reason=worker_tool_mode_or_hash_mismatch
elif [[ $startup == "$target"/x17-nouveau-535/captures/v5-* &&
      $gpu == nouveau_bound && $render == yes &&
      -w $arm && -r $snapshot &&
      -w /sys/kernel/debug/nouveau_r535_gpfifo_arm_v7 &&
      -r /sys/kernel/debug/nouveau_r535_gpfifo_v7 ]]; then
  pkg=/opt/x17/vulkan-nouveau-25.0.3.pkg.tar.zst
  if [[ $(sha256sum "$pkg" | cut -d' ' -f1) == 8ae50cf7359cb85f2ee2734b971fa2d95ab92d6399619b2c27c43fbc3748202a ]]; then
    stage=$(mktemp -d /tmp/x17-v7-nvk.XXXXXXXX)
    if bsdtar -xf "$pkg" -C "$stage" usr/lib/libvulkan_nouveau.so \
         usr/share/vulkan/icd.d/nouveau_icd.x86_64.json; then
      lib="$stage/usr/lib/libvulkan_nouveau.so"
      sed "s|/usr/lib/libvulkan_nouveau.so|$lib|" \
        "$stage/usr/share/vulkan/icd.d/nouveau_icd.x86_64.json" > "$stage/nouveau_icd.json"
      icd="$stage/nouveau_icd.json"
      if ldd "$lib" > "$out/nvk-ldd.txt" 2>&1 && ! grep -q 'not found' "$out/nvk-ldd.txt"; then
        status=FAIL
        reason=diagnostic_phase_failed
        diagnostic_failed=no
        for feature in baseline interposer push_dump; do
          for mode in control copy; do
            name="${feature}-${mode}"
            if diagnostic_phase "$name" "$mode" "$feature"; then
              sleep 2
            else
              diagnostic_failed="$name"
              break 2
            fi
          done
        done
        printf 'diagnostic_failed=%s\n' "$diagnostic_failed" >> "$out/receipt.txt"
        if [[ $diagnostic_failed == no ]]; then
          reason=combined_probe_or_capture_failed
          if phase control control; then
            sleep 2
            phase copy copy || true
          else
            printf 'skipped_after_control_failure\n' > "$out/copy.skip"
          fi
        else
          printf 'skipped_after_%s_failure\n' "$diagnostic_failed" > "$out/copy.skip"
        fi
        if [[ $(cat "$out/control.exit" 2>/dev/null) == 0 &&
              $(cat "$out/copy.exit" 2>/dev/null) == 0 ]] &&
           grep -Fq 'mode=no-copy' "$out/control/control-push.txt" 2>/dev/null &&
           grep -Fq 'full_byte_match=yes' "$out/control/control-push.txt" 2>/dev/null &&
           grep -Fq 'fence_result=0' "$out/control/control-push.txt" 2>/dev/null &&
           grep -Fq 'mode=copy' "$out/copy/copy-push.txt" 2>/dev/null &&
           grep -Fq 'full_byte_match=yes' "$out/copy/copy-push.txt" 2>/dev/null &&
           grep -Fq 'fence_result=0' "$out/copy/copy-push.txt" 2>/dev/null &&
           grep -Fq 'device_local_memory_type=' "$out/copy/copy-push.txt" 2>/dev/null; then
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
            if python3 - "$out/control/control-validation.json" "$out/copy/copy-validation.json" > "$out/command-status.txt" <<'PY'
import json
import sys
for name, path in zip(('control', 'copy'), sys.argv[1:]):
    data = json.load(open(path))
    print(f'{name}_exec_calls={data["exec_calls"]} '
          f'{name}_push_descriptors={data["push_descriptors"]} '
          f'{name}_ring_records={data["kernel_ring_records"]} '
          f'{name}_matched={data["matched_exec_pushes"]}')
    if not data['exec_calls'] or not data['push_descriptors'] or \
       data['matched_exec_pushes'] != data['push_descriptors']:
        raise SystemExit(1)
PY
            then
              status=PASS
              reason=verified_copy_rpc_exec_push_gpfifo
            fi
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
cp /opt/x17/v7/build-provenance.txt "$out/build-provenance.txt"
cp /run/x17/v7-auto.log "$out/worker.log" 2>/dev/null || true
(cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z \
    | xargs -0 sha256sum > SHA256SUMS)
if ! (cd "$out" && sha256sum -c SHA256SUMS); then
  status=FAIL
  reason=manifest_verification_failed
  printf 'status=%s\nreason=%s\n' "$status" "$reason" > "$out/result.txt"
  printf 'Initial manifest verification failed.\n' > "$out/manifest-failure.txt"
  (cd "$out" && find . -type f ! -name SHA256SUMS -print0 | sort -z \
      | xargs -0 sha256sum > SHA256SUMS)
  (cd "$out" && sha256sum -c SHA256SUMS) || true
fi
finish "result=$status reason=$reason receipt=$out"
