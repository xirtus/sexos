#!/usr/bin/env bash
# Boots a stock Linux kernel with bench.c as /init on the same emulated machine the
# SexOS gates use (q35, NVMe, 512 MiB), and prints its [bench] lines.
#   tools/bench/linux/run.sh /path/to/vmlinuz [cores] [dir with nvme*.ko{,.zst,.xz}]
# Set LINUX_BENCH_ACCEL=kvm to use KVM with -cpu host (matching the SexOS KVM CI lane).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
kernel="$1"; cores="${2:-1}"; mods="${3:-}"
accel_mode="${LINUX_BENCH_ACCEL:-tcg}"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
gcc -O2 -static -pthread -o "$work/init" "$here/bench.c"
mkdir -p "$work/root/dev" "$work/root/tmp" "$work/root/proc"
cp "$work/init" "$work/root/init"
if [[ -n "$mods" && -d "$mods" ]]; then
  mkdir -p "$work/root/mods"
  for mod in nvme-keyring nvme-auth nvme-core nvme; do
    if [[ -f "$mods/$mod.ko" ]]; then
      cp "$mods/$mod.ko" "$work/root/mods/$mod.ko"
    elif [[ -f "$mods/$mod.ko.zst" ]] && command -v zstd >/dev/null 2>&1; then
      zstd -dc "$mods/$mod.ko.zst" > "$work/root/mods/$mod.ko"
    elif [[ -f "$mods/$mod.ko.xz" ]] && command -v xz >/dev/null 2>&1; then
      xz -dc "$mods/$mod.ko.xz" > "$work/root/mods/$mod.ko"
    fi
  done
fi
(cd "$work/root" && find . | cpio -o -H newc --quiet) > "$work/initrd"
truncate -s 1G "$work/disk.img"
if [[ "$accel_mode" == "kvm" ]]; then
  cpu_args=(-cpu host)
  accel=(-accel kvm)
else
  cpu_args=(-cpu max,+pku)
  accel=(); [[ "$cores" != 1 ]] && accel=(-accel tcg,thread=multi)
fi
timeout 900 qemu-system-x86_64 -M q35 "${cpu_args[@]}" -smp "$cores" "${accel[@]}" -m 512M \
  -kernel "$kernel" -initrd "$work/initrd" -append "console=ttyS0 quiet panic=-1" \
  -drive if=none,id=nvm,file="$work/disk.img",format=raw -device nvme,serial=bench,drive=nvm \
  -display none -serial stdio -no-reboot | grep -a '^\[bench'
