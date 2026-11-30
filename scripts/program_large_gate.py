#!/usr/bin/env python3
"""A program over 64 MiB runs when the machine has room, and is refused plainly when not.

The region Files reads a program file into is sized at BOOT from free memory
(sex_pdx::program_store::image_bytes): 64 MiB on a 512 MiB machine, 128 MiB on a 4 GiB one.
The program is fortune with zero bytes after it, 72 MiB in all (the loader reads by program
headers), fetched into /bin as a compiler would be. The same disk then boots with 512 MiB,
where the run is refused with code 2 (too large)."""
import argparse,os,shutil,threading,time
from pathlib import Path
os.environ.setdefault('SEXOS_GATE_BOUND','1800')
ROOT=Path(__file__).resolve().parents[1]
from program_large_fixture import PROGRAM_BYTES, fixture_server
os.environ['SEXOS_GATE_NIC']='-netdev user,id=n0 -device e1000e,netdev=n0'
from quil_autosave_gate import boot
KEYS={' ':'spc','/':'slash','.':'dot','-':'minus'}
def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--out',required=True,type=Path);p.add_argument('--resolution',default='1280x800');a=p.parse_args()
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 with disk.open('r+b') as f:f.truncate(1024**3)
 def session(tag,memory):
  os.environ['SEXOS_GATE_MEMORY']=memory
  g=boot(a.iso,disk,a.out,tag,a.resolution);t=g['text'];q=g['q']
  def line(text):
   g['focus'](153);time.sleep(.5)
   for k in text:
    if k==':':q.cmd('send-key',{'keys':[{'type':'qcode','data':'shift'},{'type':'qcode','data':'semicolon'}],'hold-time':80})
    else:q.key(KEYS.get(k,k))
    time.sleep(.05)
   q.key('ret')
  def expect(text,pattern,timeout=60):
   s=len(t());line(text);return g['wait'](pattern,s,timeout)
  g['wait'](r'\[app.private.retired\] target=41 ',0,180);time.sleep(2)
  return g,t,expect
 g,t,expect=session('large-4g','4G')
 try:
  g['wait'](r'(?m)^\[boot\.memory\.region\] pd=11 slot=100 region=16384 bytes=134217728 rights=7 peer=0\r?$',0,10)
  with fixture_server(ROOT/'iso_root/programs/fortune','127.0.0.1',0) as server:
   threading.Thread(target=server.serve_forever,daemon=True).start()
   try:
    port=server.server_address[1]
    m=expect(f'fetch http://10.0.2.2:{port}/roomy /bin/roomy',r'\[spindle.fetch.line\] (Saved \d+ bytes|fetch: [^\n]*)',1200);assert m[1]==f'Saved {PROGRAM_BYTES} bytes',m[1]
   finally:server.shutdown()
  s=len(t());m=expect('run roomy',r'\[fortune.ready\] target=(\d+) task=(\d+) surface=(\d+) bytes=|\[spindle.program.refused\] code=(\d+)',300)
  assert m[1],f'a 4 GiB machine refused a {PROGRAM_BYTES>>20} MiB program: code={m[4]}'
  assert f'[files.program.file] bytes={PROGRAM_BYTES}' in t()[s:],'the program was not read as a file of that size'
  g['wait'](rf'\[display.text.committed\] target={m[1]} ',s,60)
  assert 'KERNEL PANIC'not in t() and 'panicked' not in t()
 finally:g['stop']()
 g,t,expect=session('large-512m','512M')
 try:
  g['wait'](r'(?m)^\[boot\.memory\.region\] pd=11 slot=100 region=16384 bytes=67108864 rights=7 peer=0\r?$',0,10)
  expect('run roomy',r'\[spindle.program.refused\] code=2\b',300)
  assert 'KERNEL PANIC'not in t() and 'panicked' not in t()
 finally:g['stop']()
 print({'ok':True,'program_bytes':PROGRAM_BYTES,'ran_with':'4G','refused_with':'512M'})
if __name__=='__main__':main()
