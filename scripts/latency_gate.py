#!/usr/bin/env python3
"""Responsiveness: time from a key press to the pixels that show it, idle and with four
programs computing flat out (`run bench spin`). Each key typed into Spindle is timed
from the host's key event to Display committing Spindle's new text to the screen
([display.text.committed] for Spindle's surface). Reports p50/p95/p99 in ms for both
phases and fails if the loaded p99 is above --max-p99-ms, or (with --max-over-idle-ms)
the loaded p95 is more than that above the idle p95: what busy programs add, apart from the serial-log
path every key's timing goes through (about 80 ms on KVM, idle or loaded). The comparison
uses p95, not p99: with a few dozen keys p99 is the single slowest key, and one key
on a shared CI host lands 100-130 ms late now and then, idle or loaded. Under QEMU TCG the numbers
are far above real hardware; they are recorded to track regressions. The plan's target
is p99 < 16 ms on hardware."""
import argparse,json,os,re,shutil,time
from pathlib import Path
os.environ.setdefault('SEXOS_GATE_BOUND','1800')
from install_program import install
from quil_autosave_gate import boot
ROOT=Path(__file__).resolve().parents[1]
COMMIT=r'\[display\.text\.committed\] target=12 '
def pct(xs,p):
 xs=sorted(xs);return xs[min(len(xs)-1,int(round(p*(len(xs)-1))))]
def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--binding',type=Path);p.add_argument('--out',required=True,type=Path);p.add_argument('--resolution',default='1280x800')
 p.add_argument('--keys',type=int,default=40);p.add_argument('--busy',type=int,default=4);p.add_argument('--max-p99-ms',type=float,default=400.0)
 p.add_argument('--max-over-idle-ms',type=float);a=p.parse_args()
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 install(disk,[('bench',(ROOT/'iso_root/programs/bench').read_bytes())])
 g=boot(a.iso,disk,a.out,'latency',a.resolution);t=g['text'];q=g['q'];serial=a.out/'latency-serial.log'
 def type_line(line):
  g['focus'](153);time.sleep(.5)
  for k in line:q.key('spc' if k==' ' else k);time.sleep(.05)
  q.key('ret')
 def measure(n):
  g['focus'](153);time.sleep(1)
  out=[];traces=[]
  for i in range(n):
   # Read only what the guest wrote since the key: rereading the whole log every
   # half millisecond costs the host a CPU the emulated cores need.
   f=open(serial,'rb');f.seek(0,2);new=b'';k='abcdefghijklmnopqrstuvwxyz'[i%26]
   t0=time.monotonic();q.key(k);marks=[((time.monotonic()-t0)*1000,0)]
   while not re.search(COMMIT.encode(),new):
    if time.monotonic()-t0>10:raise TimeoutError(f'key {i} never reached the screen')
    time.sleep(.0005);chunk=f.read()
    # When each piece of the log reached the host, for `trace`.
    if chunk:new+=chunk;marks.append(((time.monotonic()-t0)*1000,len(new)))
   f.close()
   out.append((time.monotonic()-t0)*1000);traces.append((marks,new));time.sleep(.08)
  # Clear the line again so the next command starts clean.
  for _ in range(n):q.key('backspace');time.sleep(.02)
  return out,traces
 def trace(name,xs,traces):
  """Where one key's time went: the log lines between the key and its pixels, each
  with the millisecond its last byte reached the host, for a median key and for the
  slowest ones. A line that arrives long after the one before it names the stage that
  waited. A median key leaves out lines less than 2 ms apart; a key a quarter slower
  than the median (up to three of them) shows every line, since the extra work it met
  is named by a line of its own."""
  order=sorted(range(len(xs)),key=lambda i:xs[i]);mid=order[len(order)//2]
  slow=[i for i in order[-3:] if xs[i]>=1.25*xs[mid]] or order[-1:]
  for label,i in [('median',mid)]+[('slow',i) for i in reversed(slow)]:
   marks,new=traces[i];at=0;last=0.0;shown=[];every=label=='slow' and xs[i]>=1.25*xs[mid]
   for line in new.split(b'\n')[:-1]:
    at+=len(line)+1;ms=next(m for m,size in marks if size>=at)
    if every or ms-last>=2 or re.search(COMMIT.encode(),line):shown.append(f'{ms:7.1f} +{ms-last:5.1f} {line[:150 if every else 60].decode(errors="replace").strip()}')
    last=ms
   print(f'--- {name} {label} key {i}: {xs[i]:.1f} ms, key sent in {marks[0][0]:.1f} ms, {len(new)} log bytes, {new.count(10)} lines ---');print('\n'.join(shown[-90:]),flush=True)
 def summary(xs):return {'keys':len(xs),'p50_ms':round(pct(xs,.5),1),'p95_ms':round(pct(xs,.95),1),'p99_ms':round(pct(xs,.99),1),'max_ms':round(max(xs),1)}
 try:
  g['wait'](r'\[app.private.retired\] target=41 ',0,120);time.sleep(2)
  idle,idle_traces=measure(a.keys)
  s=len(t())
  for i in range(a.busy):
   # One at a time: each must be running before the next is asked for.
   typed=len(t());type_line('run bench spin 600')
   deadline=time.time()+240
   while len(starts:=re.findall(r'\[bench\.spin\.start\] target=(\d+) ',t()[s:]))<i+1:
    stray=re.search(r'\[shell\.program\.key\.(?:down|up)\] pd=(\d+) ',t()[typed:])
    assert not stray,f'busy program {i+1}: its command was typed into program {stray[1]}\'s window, not Spindle'
    assert time.time()<deadline,f'busy program {i+1} never started';time.sleep(1)
   # Shell focuses a program's window when it maps it, which under emulation can come
   # well after [bench.spin.start]. Wait for that before the next line refocuses
   # Spindle, or the next command's keys go to this program (SMP_LATENCY_ROOT_CAUSE).
   surface=int(starts[i])+317;w=time.time()+30
   while not re.search(rf'\[shell\.focus\.set\] id={surface}\r?\n',t()[typed:]) and time.time()<w:time.sleep(.2)
  time.sleep(3)
  loaded,loaded_traces=measure(a.keys)
  trace('idle',idle,idle_traces);trace('loaded',loaded,loaded_traces)
  still=len(re.findall(r'\[bench\.spin\.done\]',t()[s:]))
  res={'idle':summary(idle),'loaded':summary(loaded),'busy_programs':a.busy,'spins_finished_during':still,'cores':os.environ.get('SEXOS_GATE_CORES','1')}
  (a.out/'latency.json').write_text(json.dumps(res))
  assert still==0,'the load ended before the loaded keys were timed'
  assert res['loaded']['p99_ms']<=a.max_p99_ms,f"loaded p99 {res['loaded']['p99_ms']} ms over {a.max_p99_ms}: {res}"
  over=round(res['loaded']['p95_ms']-res['idle']['p95_ms'],1)
  assert a.max_over_idle_ms is None or over<=a.max_over_idle_ms,f"loaded p95 is {over} ms over idle p95, more than {a.max_over_idle_ms}: {res}"
  text=t();assert 'KERNEL PANIC' not in text
  print({'ok':True,**res})
 except (AssertionError,TimeoutError):
  # Artifacts cannot always be fetched: put the evidence in the job log.
  keep=re.compile(r'\[(?:shell\.program\.(?:launch|key)|shell\.focus|shell\.key|spindle|files\.(?:program|ticket|prepare)|bench|sched\.pair|program\.(?:start|worker|exit)|ipc\.xcore|input)|PANIC|panic')
  lines=[l for l in t().splitlines() if keep.search(l)]
  print('--- serial excerpt (last 120 matching lines) ---');print('\n'.join(lines[-120:]))
  raise
 finally:g['stop']()
if __name__=='__main__':main()
