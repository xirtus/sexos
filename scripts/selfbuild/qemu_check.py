#!/usr/bin/env python3
"""Self-build A1 check without SexOS: the guest from make_guest.sh boots under plain QEMU
(one CPU, 2 GB, a virtio-mmio disk, the shape of a Drag VM), builds its program, and the
disk then starts with that program.

  qemu_check.py --guest OUT_DIR [--timeout 3000]

Drag itself is proven on the x17 (VMX); nested SVM under TCG is too slow for a compiler.
"""
import argparse,hashlib,re,subprocess,sys,time
from pathlib import Path
ROOT=Path(__file__).resolve().parents[2]
def main():
    p=argparse.ArgumentParser();p.add_argument('--guest',required=True,type=Path);p.add_argument('--timeout',type=int,default=3000);a=p.parse_args()
    disk=a.guest/'selfbuild-out.img';disk.write_bytes(bytes(4<<20));log=a.guest/'selfbuild-serial.log'
    cmd=['qemu-system-x86_64','-M','microvm,pic=on,pit=on,isa-serial=on,rtc=on,acpi=off','-cpu','max','-smp','1','-m','2048','-nodefaults','-display','none','-no-reboot',
         '-serial',f'file:{log}','-kernel',str(a.guest/'selfbuild-vmlinuz'),'-initrd',str(a.guest/'selfbuild-initrd'),
         '-append','console=ttyS0 pci=off tsc=reliable reboot=t panic=-1',
         '-drive',f'id=d,file={disk},format=raw,if=none','-device','virtio-blk-device,drive=d']
    # acpi=off: QEMU then names the disk on the kernel command line, as Drag does, and its
    # ACPI tables cannot be overwritten by a large initrd (seen with QEMU 8.2). Without ACPI
    # the guest's power-off only halts, so the guest's last line ends the run.
    if log.exists():log.unlink()
    q=subprocess.Popen(cmd);end=time.time()+a.timeout
    while q.poll() is None and time.time()<end:
        time.sleep(5)
        if log.exists() and b'selfbuild: done status=' in log.read_bytes():time.sleep(3);break
    if q.poll() is None:q.kill()
    q.wait()
    lines=[l.split('selfbuild: ',1)[1].strip() for l in log.read_text(errors='replace').splitlines() if 'selfbuild: ' in l]
    for l in lines:
        if not l.startswith('cargo ') or 'error' in l or 'warning' in l:print('[guest]',l)
    built=[re.match(r'built package=(\S+) bytes=(\d+) sha256=([0-9a-f]{64}) seconds=(\d+)',l) for l in lines];built=[m for m in built if m]
    assert built,'the guest never built its program: '+repr(lines[-5:])
    assert any(l.startswith('stored disk=vda') and 'read_back=ok' in l for l in lines),'the guest did not store the program'
    assert 'done status=0' in lines,lines[-3:]
    size=int(built[0][2]);data=disk.read_bytes()[:size]
    assert data[:4]==b'\x7fELF' and hashlib.sha256(data).hexdigest()==built[0][3],'the disk does not start with the built program'
    out=a.guest/built[0][1];out.write_bytes(data)
    subprocess.run([sys.executable,str(ROOT/'scripts/key_bytes.py'),str(out)],check=True)
    print({'ok':True,'package':built[0][1],'bytes':size,'sha256':built[0][3],'guest_seconds':int(built[0][4])})
if __name__=='__main__':main()
