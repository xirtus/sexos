#!/usr/bin/env bash
# Build the eight replacement modules and overlay them on the verified Image 66 FAT.
# The build uses the moanplug helper from the same CI artifact as the FAT.
set -euo pipefail
if [[ $# != 2 ]]; then
  echo "usage: $0 IMAGE66_ISO_ROOT NEW_OUTPUT_DIRECTORY" >&2
  exit 2
fi
source_root=$(cd "$1" && pwd)
mkdir "$2"
out=$(cd "$2" && pwd)
cd "$(dirname "$0")/.."
base="$source_root/boot.img"
sha256=fc5b2abd6a4fc697c036353bb31f7373e78cec06e47c52c2b4ae6e2739943da1
[[ $(shasum -a 256 "$base" | cut -d' ' -f1) == "$sha256" ]]
mkdir -p iso_root/programs
python3 - "$base" "$source_root/programs/moanplug" <<'PY'
import hashlib, subprocess, sys
from pathlib import Path
files = subprocess.check_output(['mtype', '-i', sys.argv[1], '::/servers/sexfiles'])
helper = Path(sys.argv[2]).read_bytes()
if hashlib.sha256(helper).digest() not in files:
    sys.exit('moanplug digest does not match the original Files binary')
PY
cp "$source_root/programs/moanplug" iso_root/programs/moanplug
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$out/target}"
build=(cargo build --locked --release --target x86_64-unknown-none)
RUSTFLAGS='-C relocation-model=static -C code-model=kernel -C link-arg=-Tkernel/linker.ld' \
  "${build[@]}" -p sex-kernel --bin sex-kernel --features diagnostic-nvidia-desktop-snapshot
pie='-C relocation-model=pic -C link-arg=-pie'
RUSTFLAGS="$pie" "${build[@]}" -p sexgpu-nv -p sexdisplay -p sexbell -p sexacpi -p silk-shell -p spindle \
  --features 'sexdisplay/diagnostic-nvidia-desktop-snapshot sexgpu-nv/diagnostic-hdmi-desktop-ce2 sexgpu-nv/diagnostic-hdmi-hda-persistent'
RUSTFLAGS="$pie --cfg aes_force_soft --cfg polyval_force_soft --cfg chacha20_force_soft --cfg poly1305_force_soft" \
  "${build[@]}" -p sexfiles
elf="$CARGO_TARGET_DIR/x86_64-unknown-none/release"
image="$out/sexos-boot.img"
cp "$base" "$image"
mcopy -o -i "$image" "$elf/sex-kernel" ::/sexos-kernel
for module in sexgpu-nv sexdisplay sexbell sexfiles sexacpi silk-shell; do
  mcopy -o -i "$image" "$elf/$module" "::/servers/$module"
done
mcopy -o -i "$image" "$elf/spindle" ::/apps/spindle
python3 scripts/check_image66_rtx.py "$base" "$image" | tee "$out/verification.json"
