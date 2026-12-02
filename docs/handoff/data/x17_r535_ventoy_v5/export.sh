#!/usr/bin/env bash
# Export a completed or failed x17 Nouveau probe from the Artix v5 live image.
set -euo pipefail
umask 077

die() { printf '%s\n' "$*" >&2; exit 1; }
[[ $# == 2 ]] || die "Usage: $0 VENTOY_MOUNT BUILD_PROVENANCE"
mountpoint=$(realpath -- "$1")
build_provenance=$(realpath -- "$2")
snapshot=/sys/kernel/debug/nouveau_r535_boot_v5
[[ -r $snapshot ]] || die "Nouveau capture unavailable. Check debugfs, kernel, and module options."
[[ -s $build_provenance ]] || die "Missing v5 image build provenance."

# Inspect the already-mounted filesystem, including the Ventoy mapper case.
mounted=$(findmnt -rn -M "$mountpoint" -o SOURCE) || die "Expected an exact Ventoy mountpoint."
[[ -b $mounted ]] || die "Ventoy mount source is not a block device."
physical=$(blkid -t PARTUUID=a1f12885-01 -o device) || die "Ventoy PARTUUID not found."
[[ -b $physical ]] || die "Expected one physical Ventoy partition."
parent=$(lsblk -ndo PKNAME "$physical")
[[ -n $parent && $(lsblk -ndo TRAN "/dev/$parent") == usb ]] || die "Ventoy parent is not USB."
for block in "$physical" "$mounted"; do
    [[ $(blkid -s UUID -o value "$block") == 4E21-0000 ]] || die "Ventoy UUID mismatch."
    [[ $(blkid -s LABEL -o value "$block") == Ventoy ]] || die "Ventoy label mismatch."
    [[ $(blkid -s TYPE -o value "$block") == exfat ]] || die "Ventoy filesystem mismatch."
done
if [[ $(realpath -- "$mounted") != $(realpath -- "$physical") ]]; then
    mapper_node=$(basename -- "$(realpath -- "$mounted")")
    [[ -d /sys/class/block/$mapper_node/dm ]] || die "Unexpected Ventoy mapper source."
fi

here=$(cd -- "$(dirname -- "$0")" && pwd)
boot_id=$(cat /proc/sys/kernel/random/boot_id)
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT

dd if="$snapshot" of="$stage/boot.bin" bs=65537 count=1 iflag=fullblock status=none
python3 "$here/decode.py" "$stage/boot.bin" > "$stage/boot.json"
cp -- "$build_provenance" "$stage/build-provenance.txt"
cat /proc/cmdline > "$stage/cmdline.txt"
lspci -nnk -s 01:00.0 > "$stage/lspci.txt"
findmnt -rn > "$stage/mounts.txt"
cat /proc/swaps > "$stage/swaps.txt"
dmesg -r > "$stage/dmesg.txt"
{
    printf 'boot_id=%s\nkernel=%s\n' "$boot_id" "$(uname -r)"
    printf 'ventoy_mounted=%s\nventoy_physical=%s\nventoy_partuuid=a1f12885-01\n' "$mounted" "$physical"
    printf 'ventoy_uuid=4E21-0000\nventoy_label=Ventoy\n'
    printf 'capture_parameter='
    cat /sys/module/nouveau/parameters/r535_boot_capture
    printf 'render_nodes_for_01:00.0:\n'
    find /sys/bus/pci/devices/0000:01:00.0/drm -maxdepth 1 -name 'renderD*' -print 2>/dev/null || true
} > "$stage/boot.txt"
{
    modinfo nouveau
    module=$(modinfo -F filename nouveau)
    if [[ -f $module ]]; then
        sha256sum -- "$module"
    fi
} > "$stage/driver.txt"

(
    cd -- "$stage"
    sha256sum boot.bin boot.json boot.txt build-provenance.txt cmdline.txt dmesg.txt \
        driver.txt lspci.txt mounts.txt swaps.txt > SHA256SUMS
)
out="$mountpoint/x17-nouveau-535/captures/v5-$boot_id"
mkdir -p -- "$(dirname -- "$out")"
mkdir -- "$out"
cp -- "$stage"/boot.bin "$stage"/boot.json "$stage"/*.txt "$out/"
sync -f "$out"
(cd -- "$out" && sha256sum -c "$stage/SHA256SUMS")
cp -- "$stage/SHA256SUMS" "$out/"
sync -f "$out"
(cd -- "$out" && sha256sum -c SHA256SUMS)
printf '%s\n' "$out"
