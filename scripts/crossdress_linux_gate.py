#!/usr/bin/env python3
"""Crossdress Linux L1 (docs/handoff/CROSSDRESS_LINUX_VM_PLAN_2026_11_29.md): a real Linux
kernel boots in a Drag VM and its userspace runs.

The gate serves Alpine's `vmlinuz-virt` (a stock distribution kernel, not built by us) and
the L1 initramfs (scripts/crossdress_linux_initramfs.sh: one static /init) over HTTP,
fetches both into SexOS from Spindle, and starts `run drag @vmlinuz-virt @initrd.cpio`.

- Always: `[drag.vmm.loaded] guest=bzimage ... entry=64` (Drag parsed Alpine's bzImage).
- With a usable VM backend (CI: SVM under QEMU TCG; the x17: VMX): the kernel's boot log on
  `[drag.serial]` (`Linux version ...`), then the init's lines, which it prints with its
  own `syscall` instruction, a fork and a wait:
  `crossdress-linux: userspace ok pid=1 syscalls=10000 child_exit=7 kernel=...`.
  Before OP_VCPU_MSRS (L1) the guest's `syscall` used the host's LSTAR and never came back.
- Without one: `[drag.vmm.refused] status=3`, unless --require-guest.
"""
import argparse,hashlib,http.server,os,re,shutil,subprocess,threading,time,urllib.request
from pathlib import Path
from install_program import install
ROOT=Path(__file__).resolve().parents[1]
KERNEL_URL=os.environ.get('CROSSDRESS_LINUX_KERNEL_URL','https://dl-cdn.alpinelinux.org/alpine/v3.20/releases/x86_64/netboot/vmlinuz-virt')
KEYS={' ':'spc','/':'slash','.':'dot','-':'minus','=':'equal'}
FILES={}
class Handler(http.server.BaseHTTPRequestHandler):
 def do_GET(self):
  body=FILES.get(self.path)
  if body is None:self.send_response(404);self.end_headers();return
  self.send_response(200);self.send_header('Content-Length',str(len(body)));self.end_headers();self.wfile.write(body)
 def log_message(self,*a):pass
class Quiet(http.server.ThreadingHTTPServer):daemon_threads=True

def kernel(work):
 local=os.environ.get('CROSSDRESS_LINUX_KERNEL')
 if local:return Path(local).read_bytes()
 path=work/'vmlinuz-virt'
 if not path.exists():
  for i in range(4):
   try:urllib.request.urlretrieve(KERNEL_URL,path);break
   except OSError:
    if i==3:raise
    time.sleep(5*(i+1))
 return path.read_bytes()

def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--out',required=True,type=Path)
 p.add_argument('--resolution',default='1280x800');p.add_argument('--require-guest',action='store_true');p.add_argument('--mem',default='128');a=p.parse_args()
 a.out.mkdir(parents=True,exist_ok=True)
 vmlinuz=kernel(a.out);assert vmlinuz[0x202:0x206]==b'HdrS','not a bzImage'
 subprocess.run(['bash',str(ROOT/'scripts/crossdress_linux_initramfs.sh'),str(a.out/'initrd.cpio')],check=True)
 FILES['/vmlinuz-virt']=vmlinuz;FILES['/initrd.cpio']=(a.out/'initrd.cpio').read_bytes()
 print(f'[gate] kernel {KERNEL_URL} {len(vmlinuz)} bytes sha256={hashlib.sha256(vmlinuz).hexdigest()}',flush=True)
 server=Quiet(('127.0.0.1',0),Handler);port=server.server_address[1]
 threading.Thread(target=server.serve_forever,daemon=True).start()
 os.environ['SEXOS_GATE_NIC']='-netdev user,id=n0 -device e1000e,netdev=n0'
 os.environ.setdefault('SEXOS_GATE_MEMORY','2G');os.environ.setdefault('SEXOS_GATE_BOUND','2400')
 from quil_autosave_gate import boot
 disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 with disk.open('r+b') as f:f.truncate(1024**3)
 drag=ROOT/'iso_root/programs/drag';assert drag.read_bytes()[:4]==b'\x7fELF'
 install(disk,[('drag',drag.read_bytes())])
 g=boot(a.iso,disk,a.out,'crossdress-linux',a.resolution);t=g['text'];q=g['q']
 def keys(text):
  for k in text:
   if k==':':q.cmd('send-key',{'keys':[{'type':'qcode','data':'shift'},{'type':'qcode','data':'semicolon'}],'hold-time':80})
   elif k=='@':q.cmd('send-key',{'keys':[{'type':'qcode','data':'shift'},{'type':'qcode','data':'2'}],'hold-time':80})
   else:q.key(KEYS.get(k,k))
   time.sleep(.06)
 def line(text):g['focus'](153);time.sleep(.5);keys(text);q.key('ret')
 try:
  g['wait'](r'\[app.private.retired\] target=41 ',0,180);time.sleep(2)
  for name in ('vmlinuz-virt','initrd.cpio'):
   s=len(t());line(f'fetch http://10.0.2.2:{port}/{name} {name}')
   m=g['wait'](r'\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)',s,600);assert m[1].startswith('Saved'),m[1]
  s=len(t());line(f'run drag @vmlinuz-virt @initrd.cpio mem={a.mem}')
  g['wait'](r'\[drag\.vmm\.start\] target=(\d+) task=(\d+)',s,180)
  loaded=g['wait'](r'\[drag\.vmm\.loaded\] guest=bzimage protocol=(0x[0-9a-f]+) entry=64 [^\n]*\n',s,300)
  end=g['wait'](r'\[drag\.serial\] crossdress-linux: userspace ok [^\n]*\n|\[drag\.vmm\.(refused|fail|stop)\][^\n]*\n',s,int(os.environ['SEXOS_GATE_BOUND'])-120)
  if 'userspace ok' in end[0]:g['wait'](r'\[drag\.vmm\.stop\][^\n]*\n',s,300)
  text=t()[s:]
  serial=re.findall(r'\[drag\.serial\] ([^\n]*)',text)
  (a.out/'guest-console.txt').write_text('\n'.join(serial)+'\n')
  assert '[drag.vmm.fail]' not in text,re.search(r'\[drag\.vmm\.fail\][^\n]*',text)[0]
  if '[drag.vmm.refused] status=3 ' in text:
   assert not a.require_guest,'--require-guest: no VM backend'
   result='refused'
  else:
   assert any(re.match(r'(\[ *[0-9.]+\] )?Linux version ',l) for l in serial),f'no Linux boot log: {serial[-20:]!r}'
   assert 'crossdress-linux: hello from Linux userspace in a Drag VM' in serial,f'init never ran: {serial[-20:]!r}'
   assert 'crossdress-linux: child process runs' in serial,serial[-10:]
   ok=[l for l in serial if l.startswith('crossdress-linux: userspace ok ')]
   # Two runs on 2026-12-05 stopped after the child's line with no "userspace ok": say
   # why the VM stopped and what the guest printed last (docs/ci/FLAKES.md).
   why=re.search(r'\[drag\.vmm\.(stop|fail)\][^\n]*',text)
   assert ok and re.match(r'crossdress-linux: userspace ok pid=1 syscalls=10000 child_exit=7 kernel=\S+',ok[0]),(ok,why[0] if why else None,serial[-8:])
   result=ok[0]
  stop=re.search(r'\[drag\.vmm\.stop\][^\n]*',text)
  assert 'KERNEL PANIC' not in t() and '[drag.fatal]' not in t()
  print({'ok':True,'result':result,'protocol':loaded[1],'stop':stop[0] if stop else None})
 finally:g['stop']()
if __name__=='__main__':main()
