#!/usr/bin/env bash
# Unattended bounded R535 RPC, NVK push and CPU GPFIFO/USERD capture.
set -u
mkdir -p /run/x17
exec 9>/run/x17/v8-auto.lock
flock -n 9 || exit 0
exec > >(tee -a /run/x17/v8-auto.log /dev/console) 2>&1
echo 'x17 v8 AUTO: bounded command worker running'

finish() {
  echo "x17 v8 AUTO: $1; rebooting in 10 seconds"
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
out="$base/v8-$boot_id"
mkdir -p "$out" || finish 'v8 receipt directory failed'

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
    /opt/x17/v8/build-provenance.txt > "$out/startup-export.log" 2>&1; then
  startup=$(tail -1 "$out/startup-export.log")
fi
echo "x17 v8 AUTO: startup=$startup gpu=$gpu"
if [[ -r $startup/boot.bin ]]; then
  python3 /opt/x17/v8/extract_promotion.py "$startup/boot.bin" \
    > "$out/startup-promotion.json" 2> "$out/startup-promotion-error.txt" || true
  python3 /opt/x17/v8/extract_vas.py "$startup/boot.bin" \
    > "$out/startup-vas.json" 2> "$out/startup-vas-error.txt" || true
  python3 /opt/x17/v8/extract_alloc.py "$startup/boot.bin" \
    > "$out/startup-alloc.json" 2> "$out/startup-alloc-error.txt" || true
fi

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
  echo "bound_stream_sha256=$(sha256sum /opt/x17/v7/bound_stream.py | cut -d' ' -f1)"
  echo "gpfifo_decoder_sha256=$(sha256sum /opt/x17/v7/decode_gpfifo.py | cut -d' ' -f1)"
  echo "promotion_extractor_sha256=$(sha256sum /opt/x17/v8/extract_promotion.py | cut -d' ' -f1)"
  echo "vas_extractor_sha256=$(sha256sum /opt/x17/v8/extract_vas.py | cut -d' ' -f1)"
  echo "alloc_extractor_sha256=$(sha256sum /opt/x17/v8/extract_alloc.py | cut -d' ' -f1)"
  echo "module_expected_sha256=$(cat /opt/x17/v8/module.sha256 2>/dev/null)"
  echo "nvk_package_sha256=$(sha256sum /opt/x17/vulkan-nouveau-25.0.3.pkg.tar.zst | cut -d' ' -f1)"
  echo "nouveau_module_sha256=$(sha256sum "$(modinfo -F filename nouveau)" | cut -d' ' -f1)"
  echo 'phase_order=baseline-control push_dump_gpfifo-control'
  echo 'phase_commands=see_each_phase/command.txt'
} > "$out/receipt.txt"
cat /proc/cmdline > "$out/cmdline.txt"
lspci -nnk -s 01:00.0 > "$out/lspci.txt" 2>&1 || true
modinfo nouveau > "$out/driver.txt" 2>&1 || true

arm=/sys/kernel/debug/nouveau_r535_copy_arm_v6
snapshot=/sys/kernel/debug/nouveau_r535_boot_v5
# Isolate Mesa's producer dump before arming the kernel GPFIFO readback.
# Each phase has its own bounded RPC window and output; stop at the first failure.
diagnostic_phase() {
  local name=$1 mode=$2 feature=$3 rc=0
  local dir="$out/$name"
  local -a args=() cmd=(timeout 25s env "VK_DRIVER_FILES=$icd")
  [[ $mode == control ]] && args=(--no-copy)
  mkdir -p "$dir"
  case $feature in
    baseline) ;;
    push_dump) cmd+=(NVK_DEBUG=push_dump) ;;
    push_dump_gpfifo) cmd+=(NVK_DEBUG=push_dump) ;;
    *) return 2 ;;
  esac
  printf '%q ' "${cmd[@]}" /opt/x17/v6/device-local-roundtrip "${args[@]}" > "$dir/command.txt"
  printf '\n' >> "$dir/command.txt"
  echo 1 > "$arm" || return 2
  if [[ $feature == push_dump_gpfifo ]]; then
    echo 1 > /sys/kernel/debug/nouveau_r535_gpfifo_arm_v7 || return 2
  fi
  "${cmd[@]}" /opt/x17/v6/device-local-roundtrip "${args[@]}" 2>&1 | \
    python3 /opt/x17/v7/bound_stream.py "$dir/output.txt" \
      "$dir/stream.json" --limit 524288
  local -a pipeline=("${PIPESTATUS[@]}")
  [[ ${pipeline[0]} == 0 && ${pipeline[1]} == 0 ]] || rc=1
  if [[ $feature == push_dump_gpfifo ]]; then
    echo 0 > /sys/kernel/debug/nouveau_r535_gpfifo_arm_v7 || rc=2
    cat /sys/kernel/debug/nouveau_r535_gpfifo_v7 > "$dir/gpfifo.bin" || rc=3
    python3 /opt/x17/v7/decode_gpfifo.py "$dir/gpfifo.bin" > "$dir/gpfifo.json" 2> "$dir/gpfifo-error.txt" || rc=4
    if ! python3 - "$dir/gpfifo.json" "$mode" > "$dir/gpfifo-status.txt" <<'PY'
import json, sys
data = json.load(open(sys.argv[1]))
print(f"records={data['count']} dropped={data['dropped']} complete={data['complete']}")
if not data['complete'] or data['dropped'] or (sys.argv[2] == 'copy' and not data['count']):
    raise SystemExit(1)
PY
    then rc=5; fi
  fi
  echo 0 > "$arm" || rc=2
  dd if="$snapshot" of="$dir/rpc.bin" bs=65537 count=1 iflag=fullblock status=none || rc=3
  python3 /opt/x17/v6/decode.py "$dir/rpc.bin" > "$dir/rpc.json" 2> "$dir/decode-error.txt" || rc=4
  python3 /opt/x17/v8/extract_promotion.py "$dir/rpc.bin" \
    > "$dir/promotion.json" 2> "$dir/promotion-error.txt" || rc=4
  python3 /opt/x17/v8/extract_vas.py "$dir/rpc.bin" \
    > "$dir/vas.json" 2> "$dir/vas-error.txt" || rc=4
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
  if [[ $feature == push_dump || $feature == push_dump_gpfifo ]] &&
     ! grep -Fq 'HDR ' "$dir/output.txt"; then rc=7; fi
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
if [[ -r /opt/x17/v7/bound_stream.py && -r /opt/x17/v7/decode_gpfifo.py &&
      -r /opt/x17/v8/extract_promotion.py && -r /opt/x17/v8/extract_vas.py &&
      -r /opt/x17/v8/extract_alloc.py &&
      -s /opt/x17/v8/module.sha256 &&
      -x /opt/x17/v6/device-local-roundtrip &&
      $(sha256sum /opt/x17/v7/bound_stream.py | cut -d' ' -f1) == 2ef722113e61a71821d1c20246e9812cb5d7926304eb5a5da9dfc5d99af200c3 &&
      $(sha256sum /opt/x17/v7/decode_gpfifo.py | cut -d' ' -f1) == 0101674fd7a528482c9d550fee0a43636ec4bb10c089b137da01afe00daf9828 &&
      $(sha256sum /opt/x17/v6/device-local-roundtrip | cut -d' ' -f1) == 1e4fe59700fa3270363f49d878d15fa27e090f5ab3a51c4dbb2415b82b97a997 &&
      $(sha256sum "$(modinfo -F filename nouveau)" | cut -d' ' -f1) == $(cat /opt/x17/v8/module.sha256 2>/dev/null) ]]; then
  tools_ready=yes
fi
printf 'worker_tools_ready=%s\n' "$tools_ready" >> "$out/receipt.txt"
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
    stage=$(mktemp -d /tmp/x17-v8-nvk.XXXXXXXX)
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
        for feature in baseline push_dump_gpfifo; do
          name="${feature}-control"
          if diagnostic_phase "$name" control "$feature"; then
            sleep 2
          else
            diagnostic_failed="$name"
            break
          fi
        done
        printf 'diagnostic_failed=%s\n' "$diagnostic_failed" >> "$out/receipt.txt"
        if [[ $diagnostic_failed == no ]]; then
          status=CAPTURE_PASS
          reason=bounded_promotion_and_first_gr_stream_requires_human_review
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
# A golden request may occur before the worker's first arm; preserve that
# startup snapshot and require one complete nine-entry pair across all windows.
python3 - "$out" <<'PYV8' > "$out/promotion-summary.txt" 2> "$out/promotion-summary-error.txt"
import json, pathlib, sys
out = pathlib.Path(sys.argv[1])
files = [out / 'startup-promotion.json', out / 'baseline-control/promotion.json',
         out / 'push_dump_gpfifo-control/promotion.json']
count = 0
for path in files:
    if not path.is_file():
        continue
    data = json.loads(path.read_text())
    if data['dropped_records'] or data['truncated_records']:
        raise SystemExit('lossy promotion snapshot')
    count += data['golden_pairs']
    print(f'{path.name} pairs={len(data["pairs"])} golden_seen={data["golden_seen"]} golden_success={data["golden_pairs"]}')
print(f'golden_pairs={count}')
if count == 0:
    raise SystemExit('golden promotion pair missing')
PYV8
if [[ $? != 0 && $status == CAPTURE_PASS ]]; then
  status=CAPTURE_INCOMPLETE
  reason=golden_promotion_pair_missing_or_lossy
fi
python3 - "$out/startup-vas.json" <<'PYVAS' > "$out/vas-summary.txt" 2> "$out/vas-summary-error.txt"
import json, pathlib, sys
path = pathlib.Path(sys.argv[1])
data = json.loads(path.read_text())
print(f'startup_vas_pairs={len(data["pairs"])} successful={data["successful_pairs"]} '
      f'dropped={data["dropped_records"]} truncated={data["truncated_records"]}')
if not data['successful_pairs'] or data['dropped_records'] or data['truncated_records']:
    raise SystemExit('successful startup VAS root control missing or lossy')
PYVAS
if [[ $? != 0 && $status == CAPTURE_PASS ]]; then
  status=CAPTURE_INCOMPLETE
  reason=startup_vas_root_missing_or_lossy
fi
# A successful VAS control alone does not establish that its root belongs to
# the golden promotion. Preserve raw handles for a bounded human correlation.
if [[ $status == CAPTURE_PASS ]]; then
  status=CAPTURE_INCOMPLETE
  reason=vas_golden_client_and_timing_correlation_pending_review
fi
printf 'status=%s\nreason=%s\n' "$status" "$reason" > "$out/result.txt"
dmesg | tail -c 16777216 > "$out/dmesg-last16MiB.txt"
cp /opt/x17/v8/build-provenance.txt "$out/build-provenance.txt"
cp /run/x17/v8-auto.log "$out/worker.log" 2>/dev/null || true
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
