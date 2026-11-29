#!/usr/bin/env bash
# Builds the Crossdress Linux L1 initramfs: tools/crossdress-linux/init.c as a static /init,
# plus /dev/console, packed as newc cpio.   scripts/crossdress_linux_initramfs.sh OUT.cpio
set -euo pipefail
root_dir="$(cd "$(dirname "$0")/.." && pwd)"
out="$1"
work="$(mktemp -d)"; trap 'rm -rf "$work"' EXIT
gcc -static -nostdlib -ffreestanding -fno-builtin -fno-tree-loop-distribute-patterns -fno-stack-protector -fno-pie -no-pie -O2 -o "$work/init" "$root_dir/tools/crossdress-linux/init.c"
mkdir -p "$work/root/dev"
cp "$work/init" "$work/root/init"
# cpio from a list so /dev/console exists without root (gen_init_cpio style is not installed).
python3 - "$work/root" "$out" <<'PY'
import os,sys,stat
root,out=sys.argv[1],sys.argv[2]
entries=[('dev',0o040755,b'',0,0),('dev/console',0o020600,b'',5,1),('init',0o100755,open(os.path.join(root,'init'),'rb').read(),0,0)]
def pad(n):return b'\0'*((4-n%4)%4)
blob=b'';ino=1
for name,mode,data,maj,mnr in entries+[('TRAILER!!!',0,b'',0,0)]:
 nm=name.encode()+b'\0'
 hdr='070701'+''.join('%08X'%v for v in (ino,mode,0,0,1,0,len(data),0,0,maj,mnr,len(nm),0))
 blob+=hdr.encode()+nm;blob+=pad(len(blob));blob+=data;blob+=pad(len(blob));ino+=1
open(out,'wb').write(blob)
PY
echo "initramfs $(stat -c %s "$out") bytes"
