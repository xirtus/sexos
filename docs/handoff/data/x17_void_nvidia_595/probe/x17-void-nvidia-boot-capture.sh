#!/usr/bin/env bash
# One NVIDIA Vulkan copy and bounded userspace ioctl trace per Void boot.
# Runs as xirtus_void when River starts. Never installs or switches drivers.
set -u -o pipefail

base=/home/xirtus_void/Documents/Codex/2026-12-01/investigate-an-external-usb-ssd-boot/outputs/void-nvidia-boot-captures
probe=/home/xirtus_void/Documents/Codex/2026-12-01/investigate-an-external-usb-ssd-boot/outputs/vk_copy_4k
icd=/usr/share/vulkan/icd.d/nvidia_icd.json
mkdir -p "$base"
exec 9>"$base/.capture.lock"
flock -n 9 || exit 0
boot_id=$(cat /proc/sys/kernel/random/boot_id)
if [[ -f $base/boot-$boot_id/.attempted ]]; then exit 0; fi
out="$base/boot-$boot_id"
mkdir -p "$out"
date -u +%FT%TZ >"$out/.attempted"

status=FAIL
reason=preflight_failed
copy_exit=not_run
copy_valid=no
ioctl_trace_valid=no
firmware=/usr/lib/firmware/nvidia/595.58.03/gsp_ga10x.bin

{
    printf 'capture_utc=%s\nboot_id=%s\n' "$(date -u +%FT%TZ)" "$boot_id"
    printf 'boot_medium=internal Void /dev/nvme0n1p3\n'
    printf 'kernel=%s\n' "$(uname -r)"
    printf 'cmdline='; cat /proc/cmdline
    printf 'gpu='; lspci -nnk -s 01:00.0
    printf 'bound_driver=%s\n' "$(basename "$(readlink -f /sys/bus/pci/devices/0000:01:00.0/driver)")"
    printf 'nvidia_package=%s\n' "$(xbps-query -p pkgver nvidia 2>&1)"
    printf 'nvidia_module=%s\n' "$(modinfo -n nvidia)"
    printf 'nvidia_module_sha256=%s\n' "$(sha256sum "$(modinfo -n nvidia)" | cut -d' ' -f1)"
    printf 'firmware_path=%s\n' "$firmware"
    if [[ -f $firmware ]]; then
        printf 'firmware_sha256=%s\n' "$(sha256sum "$firmware" | cut -d' ' -f1)"
    else
        printf 'firmware_sha256=missing\n'
    fi
    printf 'probe_sha256=%s\n' "$(sha256sum "$probe" | cut -d' ' -f1)"
    printf 'icd_sha256=%s\n' "$(sha256sum "$icd" | cut -d' ' -f1)"
    printf 'driver_version='; nvidia-smi --query-gpu=driver_version --format=csv,noheader | head -1
    printf 'gsp_version='; nvidia-smi -q | sed -n 's/^[[:space:]]*GSP Firmware Version[[:space:]]*:[[:space:]]*//p' | head -1
} >"$out/driver-receipt.txt" 2>&1

nvidia-smi -q >"$out/nvidia-smi-q.txt" 2>&1 || true
cat /proc/driver/nvidia/version >"$out/proc-driver-version.txt" 2>&1 || true
cat /proc/driver/nvidia/gpus/0000:01:00.0/information >"$out/proc-gpu-information.txt" 2>&1 || true
: >"$out/copy.txt"
: >"$out/ioctl.log"

driver=$(basename "$(readlink -f /sys/bus/pci/devices/0000:01:00.0/driver 2>/dev/null)" 2>/dev/null || true)
if [[ $(cat /sys/bus/pci/devices/0000:01:00.0/vendor 2>/dev/null) != 0x10de ||
      $(cat /sys/bus/pci/devices/0000:01:00.0/device 2>/dev/null) != 0x24dd ]]; then
    reason=gpu_identity_mismatch
elif [[ $driver != nvidia ]]; then
    reason=nvidia_not_bound
elif [[ ! -x $probe || ! -s $icd ]]; then
    reason=probe_or_icd_missing
else
    VK_DRIVER_FILES="$icd" strace -f -ttt -yy -s 256 -e trace=ioctl \
        -o "$out/ioctl.log" timeout 15s "$probe" >"$out/copy.txt" 2>&1
    copy_exit=$?
    if [[ $copy_exit == 0 ]] &&
       grep -Eq 'vendor=10de device=24dd driverID=4 ' "$out/copy.txt" &&
       grep -Eq '^copy_bytes=4096 expected_fnv64=228d5a18db560325 actual_fnv64=228d5a18db560325 match=yes$' "$out/copy.txt"; then
        copy_valid=yes
    fi
    if (( $(wc -c <"$out/ioctl.log") > 0 && $(wc -c <"$out/ioctl.log") < 16777216 )) &&
       grep -Fq 'ioctl(' "$out/ioctl.log"; then
        ioctl_trace_valid=yes
    fi
    if [[ $copy_valid == yes && $ioctl_trace_valid == yes ]]; then
        status=PASS
        reason=verified_nvidia_vulkan_copy_and_ioctl_trace
    else
        reason=copy_or_ioctl_trace_failed
    fi
fi

python3 - "$out/ioctl.log" "$out/ioctl-summary.txt" <<'PY'
from collections import Counter
from pathlib import Path
import re, sys
lines = Path(sys.argv[1]).read_text(errors='replace').splitlines()
requests = Counter()
devices = Counter()
for line in lines:
    match = re.search(r'ioctl\([^,]+, ([^,]+(?:,[^,]+)*?), 0x[0-9a-f]+\)', line)
    if match:
        requests[match.group(1).strip()] += 1
    device = re.search(r'<(/dev/[^>]+)>', line)
    if device:
        devices[device.group(1)] += 1
with Path(sys.argv[2]).open('w') as f:
    print(f'ioctl_lines={sum("ioctl(" in x for x in lines)}', file=f)
    for key, count in requests.most_common():
        print(f'request_count={count} request={key}', file=f)
    for key, count in devices.most_common():
        print(f'device_count={count} device={key}', file=f)
PY

{
    printf 'status=%s\nreason=%s\n' "$status" "$reason"
    printf 'copy_exit=%s\ncopy_valid=%s\nioctl_trace_valid=%s\n' "$copy_exit" "$copy_valid" "$ioctl_trace_valid"
    printf 'trace_class=userspace NVIDIA ioctl sequence; no GSP RPC payload\n'
    printf 'trace_path=%s\ncopy_path=%s\n' "$out/ioctl.log" "$out/copy.txt"
    printf 'ioctl_trace_bytes=%s\n' "$(wc -c <"$out/ioctl.log")"
} >"$out/result.txt"
(cd "$out" && sha256sum driver-receipt.txt nvidia-smi-q.txt proc-driver-version.txt proc-gpu-information.txt \
    copy.txt ioctl.log ioctl-summary.txt result.txt >SHA256SUMS)
printf '%s\n' "$out" >"$base/LAST_ATTEMPT"
if [[ $status == PASS ]]; then printf '%s\n' "$out" >"$base/LAST_PASS"; fi
printf 'x17 NVIDIA oracle %s: %s\n' "$status" "$out"
[[ $status == PASS ]]
