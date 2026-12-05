#!/usr/bin/env python3
"""Ordinary programs run on SexOS, built for x86_64-sex-std.json:

* `run stdhello alpha beta`: Rust against the real standard library (crates/sex-std):
  println!, arguments, HashMap, std::fs (write, append, read, read_dir, metadata,
  remove, no way above its folder, create_dir_all, file types, modified), and what a
  build tool (cargo, rustc) asks of plain std::fs: rename (also over a file while the
  renamed one is still open), set_len, sync_all, copy, canonicalize, read_dir of an empty
  folder, remove_dir_all, set_modified/set_times read back through metadata,
  set_permissions, File::lock/try_lock/try_lock_shared/unlock between two opens of one
  file, a lock held by another program (a second stdhello) that ends when it does, and
  24 threads alive at once; files as memory through the memmap2 API (crates/sex-memmap2:
  whole, a part by offset, a private copy, a written map flushed and dropped, an
  anonymous one); a shared object loaded while running (sex_std::dl, the library built
  from apps/stdhello/dl/dltest.c: refused while an import is missing, then calls, a
  constructor, relocated data, imports from the program and from sex-std, thread-local
  variables on two threads, the destructor at the last close, broken files refused);
  Command of a missing
  program refused as NotFound, threads with Arc/Mutex, mpsc, Instant, sleep.
* `run stdhello bigmem 2`: 2 GiB of heap in 256 MiB pieces, every page written and read
  back, freed and taken again (the machine here has 6 GiB: SEXOS_GATE_MEMORY; the
  system and its image in memory left under 1.5 GiB free of 3).
* `run chello one two`: C `main(argc, argv)` on sex-libc's POSIX layer: stdio streams,
  fopen/fgets/fseek/ftell, open/lseek/read, stat, rename, opendir/readdir, remove,
  errno, qsort, malloc, atexit, pread/pwrite, ftruncate/fsync, futimens/utimensat,
  flock, realpath, dlopen of a missing library and dlerror, mmap (private, shared
  with msync/munmap write-back, anonymous), poll and select on stdin/stdout/a file,
  getaddrinfo services and flags, getnameinfo, gethostbyname.
* `run cxxhello one two`: C++20 `main(argc, argv)`, an unmodified CMake project
  linked by the SexOS sysroot (scripts/build_sysroot.sh), on libc++ with exceptions (across files, through
  destructors, between threads, from the library), RTTI, iostreams, fstream,
  std::filesystem, std::thread, futures and condition variables.
* `run vellum`: the PDF viewer (hayro) writes welcome.pdf into its folder, reads it back
  through std::fs, renders page 1 with ink on it, turns to page 2 on Right, and closes.
* `run +net chello net 10.0.2.2 ECHO`: the same C program's sockets (getaddrinfo,
  connect, send/recv, select, poll, UDP sendto/recvfrom) against the echo services.
* `run +net stdnet 10.0.2.2 ECHO LISTEN`: std::net against TCP and UDP echo services
  on this host (QEMU's user network): connect, echo, two threads on one connection,
  read timeouts, non-blocking reads, UDP, a refused port, and a TcpListener the gate
  connects to through a forwarded port. SystemTime must match this host's clock.
* `run +net stdnet-async 10.0.2.2 ECHO LISTEN2 HTTP`: async Rust (tokio's multi-threaded
  runtime over mio, hyper): timers, a waker from another thread, 64 tasks, a 64 KiB TCP
  echo, 16 connections at once, a read timeout, UDP, hyper's client against an HTTP
  server here and hyper's server answering three requests from here. Then
  `run +net stdnet-async bench 10.0.2.2 ECHO 16 200` prints echo round trips per second
  and p50/p99 microseconds (recorded, not judged: QEMU's user network sets the pace).

Every check must pass, output must reach the window and the serial record, the program
must wait for its window to close after main returns, and each must run twice."""
import argparse,os,re,shutil,socket,socketserver,threading,time
from pathlib import Path
from install_program import install

class Echo(socketserver.BaseRequestHandler):
 def handle(self):
  while True:
   b=self.request.recv(65536)
   if not b:break
   self.request.sendall(b)
  self.request.shutdown(socket.SHUT_WR)
class EchoServer(socketserver.ThreadingTCPServer):daemon_threads=True;allow_reuse_address=True
def free_port():
 with socket.socket() as s:s.bind(('127.0.0.1',0));return s.getsockname()[1]
ECHO=EchoServer(('127.0.0.1',0),Echo);ECHO_PORT=ECHO.server_address[1]
threading.Thread(target=ECHO.serve_forever,daemon=True).start()
UDP=socket.socket(socket.AF_INET,socket.SOCK_DGRAM);UDP.bind(('127.0.0.1',ECHO_PORT))
def udp_echo():
 while True:
  b,a=UDP.recvfrom(65536);UDP.sendto(b,a)
threading.Thread(target=udp_echo,daemon=True).start()
import http.client,http.server
class Hello(http.server.BaseHTTPRequestHandler):
 protocol_version='HTTP/1.1'
 def do_GET(self):
  b=b'hello from the host';self.send_response(200);self.send_header('content-length',str(len(b)));self.end_headers();self.wfile.write(b)
 def log_message(self,*a):pass
HTTP=http.server.ThreadingHTTPServer(('127.0.0.1',0),Hello);HTTP.daemon_threads=True;HTTP_PORT=HTTP.server_address[1]
threading.Thread(target=HTTP.serve_forever,daemon=True).start()
LISTEN=8080;FORWARD=free_port();LISTEN2=8081;FORWARD2=free_port()
os.environ['SEXOS_GATE_NIC']=f'-netdev user,id=n0,hostfwd=tcp:127.0.0.1:{FORWARD}-:{LISTEN},hostfwd=tcp:127.0.0.1:{FORWARD2}-:{LISTEN2} -device e1000e,netdev=n0'
from quil_autosave_gate import boot
# Several programs, a PDF page rendered twice under emulation.
os.environ.setdefault('SEXOS_GATE_BOUND','1500')
# Room for the 2 GiB a program takes below (`stdhello bigmem 2`).
os.environ.setdefault('SEXOS_GATE_MEMORY','6G')
ROOT=Path(__file__).resolve().parents[1]
SURFACE={int(a):int(b)for a,b in re.findall(r'app: App::Program, ordinal: \d+, target: (\d+), surface: (\d+)',(ROOT/'crates/sex-pdx/src/app_catalog.rs').read_text())}
PROGRAMS=[
 ('stdhello','alpha beta',r'\[std\.out\] arguments: \["alpha", "beta"\]\n',r'\[stdhello\.(ok|fail)\] passed=(\d+)/(\d+)\n',30),
 ('chello','one two',r'\[std\.out\] arguments: \[one\] \[two\]\n',r'\[chello\.(ok|fail)\] passed=(\d+)/(\d+)\n',36),
 ('cxxhello','one two',r'\[std\.out\] arguments: \[one\] \[two\]\n',r'\[cxxhello\.(ok|fail)\] passed=(\d+)/(\d+)\n',32),
]
def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--binding',type=Path);p.add_argument('--out',required=True,type=Path);p.add_argument('--resolution',default='1280x800');a=p.parse_args()
 elfs=[(n,(ROOT/'iso_root/programs'/n).read_bytes()) for n in [p[0] for p in PROGRAMS]+['vellum','stdnet','stdnet-async']]
 assert all(e[:4]==b'\x7fELF' for _,e in elfs)
 if b'This build has no C compiler output (musl headers were missing).' in dict(elfs)['chello']:
  raise SystemExit('chello is the no-compiler fallback: install musl headers or set MUSL_INCLUDE, then rebuild before running this gate')
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 install(disk,elfs)
 g=boot(a.iso,disk,a.out,'std',a.resolution);t=g['text'];q=g['q']
 def run(line):
  g['focus'](153);time.sleep(.5)
  for k in line:
   if k=='+':q.cmd('send-key',{'keys':[{'type':'qcode','data':'shift'},{'type':'qcode','data':'equal'}],'hold-time':80})
   else:q.key({' ':'spc','.':'dot'}.get(k,k))
   time.sleep(.05)
  q.key('ret')
 def started(name,args,said,score,least,net=False):
  s=len(t());run(f'run {"+net " if net else ""}{name} {args}')
  g['wait'](said,s,600)
  m=g['wait'](score,s,600)
  if m[1]!='ok':
   time.sleep(1);raise AssertionError(f'{name} checks failed: '+''.join(re.findall(r'\[std\.out\] FAIL[^\n]*\n',t()[s:]))+'what it said about them:\n'+''.join(l+'\n' for l in t()[s:].split('\n') if re.search(r'\[stdhello\.(failed|detail)\]|\[std\.dl\.|\[std\.exit\]|\[files\.pipe\.|\[shell\.program\.[a-z_.]*(denied|fail|refus)',l))[-6000:])
  assert int(m[3])>=least and m[2]==m[3],f'not every check ran: {m[0]}'
  e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s+m.end(),60) # its own exit, after its score
  return dict(name=name,target=int(e[1]),task=int(e[2]),passed=int(m[2]))
 def close(r):
  s=len(t());g['focus'](SURFACE[r['target']]);time.sleep(.5);q.key('f11')
  g['wait'](rf'\[app\.private\.retired\] target={r["target"]} task={r["task"]} ',s,180)
 try:
  g['wait'](r'\[app.private.retired\] target=41 ',0,120)
  runs=[]
  for prog in PROGRAMS:
   first=started(*prog);g['wait'](rf'\[display.text.committed\] target={first["target"]} ',0,60)
   time.sleep(1);q.cmd('screendump',{'filename':str(a.out/f'{prog[0]}.ppm')})
   close(first);second=started(*prog);close(second);runs+=[first,second]
  # The shared object stdhello loaded: its code was sealed, and it wrote through sex-std.
  text=t()
  assert re.search(r'\[std\.dl\.loaded\] name=\S*stdhello-dl\.so bytes=\d+ code_pages=[1-9]\d* tls=[1-9]\d* constructors=1\n',text),'no shared object was loaded'
  assert '[std.out] from the library' in text and re.search(r'\[std\.dl\.closed\] name=\S*stdhello-dl\.so\n',text)
  # A compiler's worth of memory in one program.
  s=len(t());run('run stdhello bigmem 2')
  m=g['wait'](r'\[stdhello\.bigmem\] (ok|fail) bytes=(\d+) again=(\d) ms=(\d+)\n',s,1500)
  assert m[1]=='ok' and int(m[2])==2<<30,f'2 GiB of heap: {m[0]}'+''.join(l+'\n' for l in t()[s:].split('\n') if re.search(r'memory|heap|\[std\.|\[mem|fault',l))[-4000:]
  e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s,120)
  g['wait'](rf'\[app\.private\.retired\] target={e[1]} task={e[2]} ',s,300)
  runs.append(dict(name='bigmem',bytes=int(m[2]),ms=int(m[4])))
  for n in range(2):
   s=len(t());run('run vellum')
   o=g['wait'](r'\[pdf\.open\] target=(\d+) task=(\d+) name=welcome\.pdf pages=2\n',s,600)
   m=g['wait'](r'\[pdf\.page\] page=1 pages=2 width=(\d+) height=(\d+) ink=(\d+) ms=(\d+)\n',s,900)
   assert int(m[1])>=300 and int(m[3])>2000,f'page 1 looks empty: {m[0]}'
   time.sleep(1)
   if n==0:q.cmd('screendump',{'filename':str(a.out/'pdf-page1.ppm')})
   g['focus'](SURFACE[int(o[1])]);time.sleep(.5)
   s2=len(t());q.key('right')
   m=g['wait'](r'\[pdf\.page\] page=2 pages=2 width=\d+ height=\d+ ink=(\d+) ms=\d+\n',s2,900)
   assert int(m[1])>1000
   if n==0:time.sleep(1);q.cmd('screendump',{'filename':str(a.out/'pdf-page2.ppm')})
   q.key('f11');g['wait'](r'\[pdf\.closed\]\n',s2,60)
   g['wait'](rf'\[app\.private\.retired\] target={o[1]} task={o[2]} ',s2,180)
   runs.append({'name':'pdf','ink':int(m[1])})
  for n in range(2):
   s=len(t());run(f'run +net stdnet 10.0.2.2 {ECHO_PORT} {LISTEN}')
   c=g['wait'](r'\[stdnet\.clock\] seconds=(\d+)\n',s,600)
   assert abs(int(c[1])-time.time())<600,f'civil time is off: {c[1]} vs {int(time.time())}'
   g['wait'](rf'\[stdnet\.listening\] port={LISTEN}\n',s,900)
   pong=b''
   for _ in range(60):
    try:
     with socket.create_connection(('127.0.0.1',FORWARD),timeout=20) as c2:
      c2.sendall(b'ping')
      while len(pong)<4:
       b=c2.recv(4)
       if not b:break
       pong+=b
     if pong==b'pong':break
    except OSError:pass
    time.sleep(1)
   assert pong==b'pong',f'the listener answered {pong!r}'
   m=g['wait'](r'\[stdnet\.(ok|fail)\] passed=(\d+)/(\d+)\n',s,600)
   if m[1]!='ok':
    time.sleep(1);raise AssertionError('stdnet checks failed:\n'+''.join(re.findall(r'\[std\.out\][^\n]*\n',t()[s:])))
   e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s,60)
   r=dict(name='stdnet',target=int(e[1]),task=int(e[2]),passed=int(m[2]),clock_skew=int(c[1])-int(time.time()))
   if n==0:time.sleep(1);q.cmd('screendump',{'filename':str(a.out/'stdnet.ppm')})
   close(r);runs.append(r)
  # Async Rust: tokio + hyper, twice; then the echo benchmark once.
  for n in range(2):
   s=len(t());run(f'run +net stdnet-async 10.0.2.2 {ECHO_PORT} {LISTEN2} {HTTP_PORT}')
   g['wait'](rf'\[stdnet-async\.listening\] port={LISTEN2}\n',s,900)
   answers=[]
   for _ in range(60):
    try:
     c2=http.client.HTTPConnection('127.0.0.1',FORWARD2,timeout=20)
     for path in ['/ping','/ping']:
      c2.request('GET',path);r2=c2.getresponse();answers.append((r2.status,r2.read()))
     c2.close()
     c3=http.client.HTTPConnection('127.0.0.1',FORWARD2,timeout=20);c3.request('GET','/gate');r3=c3.getresponse();answers.append((r3.status,r3.read()));c3.close()
     break
    except (OSError,http.client.HTTPException):answers=[];time.sleep(1)
   assert answers==[(200,b'pong'),(200,b'pong'),(200,b'SexOS async /gate')],f'the hyper server answered {answers!r}'
   m=g['wait'](r'\[stdnet-async\.(ok|fail)\] passed=(\d+)/(\d+)\n',s,600)
   if m[1]!='ok':
    time.sleep(1);raise AssertionError('stdnet-async checks failed:\n'+''.join(re.findall(r'\[std\.out\][^\n]*\n',t()[s:])))
   assert int(m[3])>=10 and m[2]==m[3],f'not every check ran: {m[0]}'
   e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s+m.end(),60)
   r=dict(name='stdnet-async',target=int(e[1]),task=int(e[2]),passed=int(m[2]))
   if n==0:time.sleep(1);q.cmd('screendump',{'filename':str(a.out/'stdnet-async.ppm')})
   close(r);runs.append(r)
  s=len(t());run(f'run +net stdnet-async bench 10.0.2.2 {ECHO_PORT} 16 200')
  m=g['wait'](r'\[stdnet-async\.bench\] connections=(\d+) rounds=(\d+) per_second=(\d+) p50_us=(\d+) p99_us=(\d+) seconds=([\d.]+)\n',s,900)
  assert int(m[2])==16*200,f'not every echo came back: {m[0]}'
  e=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s+m.end(),60)
  r=dict(name='stdnet-async-bench',target=int(e[1]),task=int(e[2]),per_second=int(m[3]),p50_us=int(m[4]),p99_us=int(m[5]))
  print('async echo benchmark:',r)
  close(r);runs.append(r)
  # The C library's sockets, in a run given the network.
  r=started('chello',f'net 10.0.2.2 {ECHO_PORT}',r'\[std\.out\] arguments: \[net\] ',r'\[chello\.(ok|fail)\] passed=(\d+)/(\d+)\n',35,net=True)
  close(r);runs.append(r)
  text=t();assert 'KERNEL PANIC' not in text and '[std.abort]' not in text and 'KERNEL PAGE FAULT' not in text
  print({'ok':True,'runs':runs})
 finally:g['stop']()
if __name__=='__main__':main()
