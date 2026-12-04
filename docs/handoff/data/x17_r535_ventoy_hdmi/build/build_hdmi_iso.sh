#!/usr/bin/env bash
# Build only the distinct HDMI ISO from the isolated, already compiled module.
# Never addresses the physical Ventoy device or an internal disk.
set -euo pipefail
shopt -s nullglob

here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
job=$(cd -- "$here/.." && pwd)
work=$(cd -- "$job/.." && pwd)
v8="$work/v8-agent"
release=6.13.8-artix1-1-x17-r535-v5
iso="$job/x17-nouveau-r535-hdmi-kms-AUTO-6.13.8.iso"
mapfile -t module < <(find "$job/module-root" -type f -name nouveau.ko.zst -print 2>/dev/null)
worker="$job/livefs/opt/x17/hdmi/auto-hdmi.sh"
early="$job/initramfs-early-hdmi.cpio"
tail="$job/initramfs-tail-from-v8.zst"
initrd="$job/iso-tree/boot/initramfs-x86_64.img"
livefs="$job/iso-tree/LiveOS/livefs.img"
manifest="$job/packaging-source/BUILD_SHA256SUMS"
log="$job/packaging-source"
mkdir -p "$log"

[[ -f "$v8/x17-nouveau-r535-v8-AUTO-golden-promotion-6.13.8.iso" ]]
printf '%s  %s\n' \
  0e2d3c41110ab995a8416ef4ea521023d92d3741444f6f0d4a1a90f40e247f46 \
  "$v8/x17-nouveau-r535-v8-AUTO-golden-promotion-6.13.8.iso" \
  | sha256sum -c -
[[ ${#module[@]} == 1 && -f ${module[0]} && -x $worker ]]
[[ ${module[0]} == *"/lib/modules/$release/updates/nouveau.ko.zst" ]]
[[ -f $job/initramfs/usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst ]]
[[ $(sha256sum "$job/initramfs/usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst" | cut -d' ' -f1) == 7f399b28387c6d02a1e5b56a02f0cbc01f5c39939bc61a4b79f97799dc0631c4 ]]
# The accepted v8 image keeps this firmware in early initramfs only.  The
# HDMI worker also hashes it after switch_root, so add the identical pinned
# bytes to the live overlay rather than weakening the runtime identity gate.
mkdir -p "$job/livefs/usr/lib/firmware/nvidia/ga102/gsp"
cp -f -- "$job/initramfs/usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst" \
  "$job/livefs/usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst"
[[ $(sha256sum "$job/livefs/usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst" | cut -d' ' -f1) == 7f399b28387c6d02a1e5b56a02f0cbc01f5c39939bc61a4b79f97799dc0631c4 ]]

modinfo -F vermagic "${module[0]}" | sed 's/[[:space:]]*$//' | grep -Fx "$release SMP preempt mod_unload"
modinfo -F sig_id "${module[0]}" | grep -Fx 'PKCS#7'
cp -f -- "${module[0]}" "$job/livefs/usr/lib/modules/$release/kernel/drivers/gpu/drm/nouveau/nouveau.ko.zst"
cp -f -- "${module[0]}" "$job/initramfs/usr/lib/modules/$release/kernel/drivers/gpu/drm/nouveau/nouveau.ko.zst"
cmp -- "${module[0]}" "$job/livefs/usr/lib/modules/$release/kernel/drivers/gpu/drm/nouveau/nouveau.ko.zst"
cmp -- "${module[0]}" "$job/initramfs/usr/lib/modules/$release/kernel/drivers/gpu/drm/nouveau/nouveau.ko.zst"
sha256sum "${module[0]}" | cut -d' ' -f1 > "$job/livefs/opt/x17/hdmi/module.sha256"

python3 - "$job" <<'PY'
import pathlib, sys
job = pathlib.Path(sys.argv[1])
local = job/'livefs/etc/local.d/x17-capture.start'
s = local.read_text()
needle = 'case " $(cat /proc/cmdline) " in\n'
assert s.count(needle) == 1
assert s.count('x17.r535.hdmi.auto=1') <= 1
insert = '''  *" x17.r535.hdmi.auto=1 "*)
    rm -f /etc/runit/runsvdir/default/sddm
    printf 'x17 HDMI AUTO: starting bounded R535 powered-sink oracle\\n' >/dev/console
    mkdir -p /run/x17
    /usr/bin/setsid -f /usr/bin/nohup /opt/x17/hdmi/auto-hdmi.sh \\
      </dev/null >/run/x17/hdmi-start.log 2>&1
    exit 0
    ;;
'''
if 'x17.r535.hdmi.auto=1' not in s:
    s = s.replace(needle, needle + insert, 1)
local.write_text(s)
local.chmod(0o755)

cfg = job/'iso-tree/boot/grub/kernels.cfg'
s = cfg.read_text()
if 'x17.r535.v8.auto=1' in s:
    s = s.replace('nouveau.r535_gpfifo_capture=1 x17.r535.v8.auto=1',
                  'nouveau.r535_hdmi_capture=1 x17.r535.hdmi.auto=1')
    s = s.replace('x17 v8 AUTO: golden GR promotion and VAS roots, export, reboot',
                  'x17 HDMI AUTO: powered sink, first modeset, two patterns, export, reboot')
assert s.count('nouveau.modeset=2 nouveau.config=NvGspRm=1 nouveau.r535_boot_capture=1 nouveau.r535_hdmi_capture=1') == 1
s = s.replace('nouveau.modeset=2 nouveau.config=NvGspRm=1 nouveau.r535_boot_capture=1 nouveau.r535_hdmi_capture=1',
              'nouveau.modeset=1 nouveau.config=NvGspRm=1 nouveau.r535_boot_capture=1 nouveau.r535_hdmi_capture=1', 1)
assert 'x17.r535.hdmi.auto=1' in s and 'x17.r535.v8.auto=1' not in s
assert 'nouveau.modeset=1 nouveau.config=NvGspRm=1 nouveau.r535_boot_capture=1 nouveau.r535_hdmi_capture=1' in s
cfg.write_text(s)
PY
bash -n "$worker"
sh -n "$job/livefs/etc/local.d/x17-capture.start"

# The v8 initramfs is an uncompressed early newc archive plus an unchanged
# compressed tail. Preserve the tail byte-for-byte; only early module changes.
base_initrd="$v8/iso-tree/boot/initramfs-x86_64.img"
base_early="$v8/initramfs-early-v8.cpio"
base_size=$(stat -c %s "$base_early")
base_total=$(stat -c %s "$base_initrd")
(( base_total > base_size ))
cmp -n "$base_size" "$base_early" "$base_initrd"
tail -c +"$((base_size + 1))" "$base_initrd" > "$tail"
(cd "$job/initramfs" && find . -print0 | LC_ALL=C sort -z | cpio --null --quiet -o -H newc --reproducible) > "$early"
cat "$early" "$tail" > "$initrd"

rm -f "$livefs"
"$work/v7-agent/tools/usr/bin/mksquashfs" "$job/livefs" "$livefs" \
  -comp zstd -b 131072 -noappend -no-progress > "$log/mksquashfs-hdmi.log" 2>&1
(cd "$job/iso-tree/LiveOS" && md5sum livefs.img > livefs.img.md5)

xorriso="$work/v7-agent/tools/usr/bin/xorriso"
"$xorriso" -indev "$v8/x17-nouveau-r535-v8-AUTO-golden-promotion-6.13.8.iso" \
  -outdev "$iso" \
  -map "$livefs" /LiveOS/livefs.img \
  -map "$job/iso-tree/LiveOS/livefs.img.md5" /LiveOS/livefs.img.md5 \
  -map "$job/iso-tree/boot/grub/kernels.cfg" /boot/grub/kernels.cfg \
  -map "$initrd" /boot/initramfs-x86_64.img \
  -boot_image any replay -commit -end > "$log/xorriso-hdmi.log" 2>&1
"$xorriso" -indev "$iso" -report_el_torito plain -report_system_area plain \
  > "$log/iso-boot-metadata.txt" 2>&1
grep -q 'El Torito' "$log/iso-boot-metadata.txt"
grep -q 'MBR grub2-mbr' "$log/iso-boot-metadata.txt"

rm -rf "$job/iso-verify"
mkdir -p "$job/iso-verify"
"$xorriso" -indev "$iso" -osirrox on \
  -extract /LiveOS/livefs.img "$job/iso-verify/livefs.img" \
  -extract /boot/initramfs-x86_64.img "$job/iso-verify/initramfs.img" \
  -extract /boot/grub/kernels.cfg "$job/iso-verify/kernels.cfg" \
  > "$log/iso-extract.log" 2>&1
cmp "$livefs" "$job/iso-verify/livefs.img"
cmp "$initrd" "$job/iso-verify/initramfs.img"
cmp "$job/iso-tree/boot/grub/kernels.cfg" "$job/iso-verify/kernels.cfg"
unsquashfs="$work/v7-agent/tools/usr/bin/unsquashfs"
"$unsquashfs" -cat "$job/iso-verify/livefs.img" \
  usr/lib/modules/$release/kernel/drivers/gpu/drm/nouveau/nouveau.ko.zst \
  > "$job/iso-verify/livefs-nouveau.ko.zst"
cmp "${module[0]}" "$job/iso-verify/livefs-nouveau.ko.zst"
"$unsquashfs" -cat "$job/iso-verify/livefs.img" \
  usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst \
  > "$job/iso-verify/livefs-gsp-535.113.01.bin.zst"
cmp "$job/livefs/usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst" \
  "$job/iso-verify/livefs-gsp-535.113.01.bin.zst"
mkdir -p "$job/iso-verify/early-unpacked"
(cd "$job/iso-verify/early-unpacked" && cpio --quiet -id --no-absolute-filenames \
  < "$job/iso-verify/initramfs.img")
cmp "${module[0]}" \
  "$job/iso-verify/early-unpacked/usr/lib/modules/$release/kernel/drivers/gpu/drm/nouveau/nouveau.ko.zst"
cmp "$job/initramfs/usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst" \
  "$job/iso-verify/early-unpacked/usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst"

# Check every HDMI user probe, decoder and worker file as packed, not merely
# the staging directory. Extra stale binaries in this profile are rejected.
: > "$job/iso-verify/packed-hdmi.sha256"
while IFS= read -r -d '' source; do
  rel=${source#"$job/livefs/opt/x17/hdmi/"}
  mkdir -p "$job/iso-verify/hdmi/$(dirname "$rel")"
  packed="$job/iso-verify/hdmi/$rel"
  "$unsquashfs" -cat "$job/iso-verify/livefs.img" "opt/x17/hdmi/$rel" > "$packed"
  cmp "$source" "$packed"
  sha256sum "$packed" >> "$job/iso-verify/packed-hdmi.sha256"
done < <(find "$job/livefs/opt/x17/hdmi" -type f -print0)
[[ -s "$job/iso-verify/packed-hdmi.sha256" ]]

sha256sum "$iso" "${module[0]}" "$worker" "$initrd" "$livefs" \
  "$job/iso-tree/boot/grub/kernels.cfg" \
  "$job/initramfs/usr/lib/firmware/nvidia/ga102/gsp/gsp-535.113.01.bin.zst" \
  > "$manifest"
cat "$manifest"
