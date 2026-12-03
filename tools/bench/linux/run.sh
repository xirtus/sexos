#!/usr/bin/env bash
# Boots a stock Linux kernel with bench.c as /init on the same emulated or KVM machine the
# SexOS gates use (q35, NVMe, 512 MiB), and prints its [bench] / [bench.metric] lines.
#
# Usage:
#   tools/bench/linux/run.sh /path/to/vmlinuz [cores] [mods_dir]
#
# Environment overrides:
#   BENCH_ACCEL=tcg|kvm|auto  (default: tcg; kvm uses -accel kvm -cpu host)
#   BENCH_CPU=<qemu-cpu>      (default: host for kvm, max,+pku for tcg)
#   BENCH_MEM=<size>          (default: 512M)
#   BENCH_OUT=<dir>           (optional: writes linux-bench.log and bench.json)
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
kernel="$1"; cores="${2:-1}"; mods="${3:-}"
accel_mode="${BENCH_ACCEL:-tcg}"
mem="${BENCH_MEM:-512M}"
out_dir="${BENCH_OUT:-}"

if [[ "$accel_mode" == "auto" ]]; then
  if [[ -r /dev/kvm && -w /dev/kvm ]]; then
    accel_mode="kvm"
  else
    accel_mode="tcg"
  fi
fi

if [[ "$accel_mode" == "kvm" ]]; then
  if [[ ! -r /dev/kvm || ! -w /dev/kvm ]]; then
    echo "[bench.linux] BENCH_ACCEL=kvm needs readable/writable /dev/kvm" >&2
    exit 1
  fi
  cpu="${BENCH_CPU:-host}"
  accel=(-accel kvm)
else
  cpu="${BENCH_CPU:-max,+pku}"
  accel=()
  [[ "$cores" != 1 ]] && accel=(-accel tcg,thread=multi)
fi

work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
gcc -O2 -static -pthread -o "$work/init" "$here/bench.c"
mkdir -p "$work/root/dev" "$work/root/tmp" "$work/root/proc"
cp "$work/init" "$work/root/init"
if [[ -n "$mods" ]]; then
  mkdir -p "$work/root/mods"
  cp "$mods"/*.ko "$work/root/mods/"
fi
(cd "$work/root" && find . | cpio -o -H newc --quiet) > "$work/initrd"
truncate -s 1G "$work/disk.img"

log_file="$work/linux-bench.log"
timeout 900 qemu-system-x86_64 -M q35 -cpu "$cpu" -smp "$cores" "${accel[@]}" -m "$mem" \
  -kernel "$kernel" -initrd "$work/initrd" -append "console=ttyS0 quiet panic=-1" \
  -drive if=none,id=nvm,file="$work/disk.img",format=raw -device nvme,serial=bench,drive=nvm \
  -display none -serial stdio -no-reboot | grep -a '^\[bench' | tee "$log_file"

if [[ -n "$out_dir" ]]; then
  mkdir -p "$out_dir"
  cp "$log_file" "$out_dir/linux-bench.log"
  python3 - "$log_file" "$out_dir/bench.json" "$accel_mode" "$cpu" "$cores" <<'PY'
import json, re, sys
from pathlib import Path

text = Path(sys.argv[1]).read_text(errors="replace")
out = {"os": "linux", "accel": sys.argv[3], "cpu": sys.argv[4], "cores": sys.argv[5]}
for name, cycles in re.findall(r"\[bench\]\s+name=([A-Za-z0-9_.-]+)\s+ops=\d+\s+cycles=(\d+)", text):
    out[name] = int(cycles)
for name, val in re.findall(r"\[bench\.metric\]\s+name=([A-Za-z0-9_.-]+)\s+value=([0-9.]+)", text):
    out[name] = float(val)
Path(sys.argv[2]).write_text(json.dumps(out, indent=2) + "\n")
PY
fi
