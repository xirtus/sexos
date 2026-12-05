#!/usr/bin/env python3
"""Every program row in use at once, closed one after another without waiting for the
kernel to release any, then every row opened again. Each close must end in the row's
release ([app.private.retired]) and each reopening must run on a released row with a new
task. A row that stays in use after its window closed, or a reopening that never starts,
fails here with the lifecycle lines of the rows concerned.

Without `--program` the rows run the image's own `hello` (the launcher's Run Program).
With `--program 'NAME ARGS'` each is `run NAME ARGS` typed into Spindle: a program read
from the disk by Files, with its own console window, as a person starts one, and three more
starts are asked for and refused while every row is in use. That run ends with ten
background programs (`spawn hum 10`) started and ended, on however many cores it has."""
import argparse,os,re,shutil,sys,time
from pathlib import Path
from quil_autosave_gate import boot
from quil_workflow_gate import palette_select,palette_commands
from program_launch_gate import TEXT
from install_program import install
ROOT=Path(__file__).resolve().parents[1]
# Starts asked for with every row in use, each round of a `--program` run.
REFUSED=3
LIFECYCLE=r'\[(?:app\.(?:exit\.notice|service\.ack|retire\.waits|private\.retired|rebirth\.\w+)|shell\.program\.\w+|shell\.launch\.denied|service\.(?:hung|slow)|pdx\.reply\.denied|crash\.record|pixel\.pages\.release)\]'
def rows(root):
 """Program rows Shell offers: every catalogued Program incarnation but the starter."""
 catalog=(root/'crates/sex-pdx/src/app_catalog.rs').read_text()
 return [int(t) for o,t in re.findall(r'app: App::Program, ordinal: (\d+), target: (\d+),',catalog) if o!='0']
def explain(text,stuck):
 """What the log says about rows that never finished, and what Shell last refused."""
 lines=[l for l in text.splitlines() if re.search(LIFECYCLE,l)]
 for target,task in stuck:
  mine=[l for l in lines if re.search(rf'target={target}\b',l)]
  print(f'--- row {target} task {task}: last lifecycle lines ---',*mine[-14:],sep='\n',file=sys.stderr)
 other=[l for l in lines if re.search(r'\[(?:shell\.program\.denied|shell\.launch\.denied|service\.(?:hung|slow)|pdx\.reply\.denied|crash\.record)\]',l)]
 print('--- refusals, slow or hung services, crash records ---',*other[-30:],sep='\n',file=sys.stderr)
 print('--- last lifecycle lines of any row ---',*lines[-40:],sep='\n',file=sys.stderr,flush=True)
def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path);p.add_argument('--out',required=True,type=Path)
 p.add_argument('--resolution',default='1920x1080');p.add_argument('--rounds',type=int,default=2);p.add_argument('--program');a=p.parse_args()
 a.out.mkdir(parents=True,exist_ok=True);disk=a.out/'nvme.img';shutil.copyfile(a.source_disk,disk)
 want=rows(ROOT);assert len(want)>=8,f'catalog names {len(want)} program rows'
 surface={int(x):int(y) for x,y in re.findall(r'app: App::Program, ordinal: \d+, target: (\d+), surface: (\d+)',(ROOT/'crates/sex-pdx/src/app_catalog.rs').read_text())}
 if a.program:
  name=a.program.split()[0];elf=(ROOT/'iso_root/programs'/name).read_bytes();assert elf[:4]==b'\x7fELF';install(disk,[(name,elf),('hum',(ROOT/'iso_root/programs/hum').read_bytes())])
 g=boot(a.iso,disk,a.out,'rows',a.resolution);t=g['text'];q=g['q'];commands=palette_commands(ROOT)
 def line(text):
  g['focus'](153);time.sleep(.5)
  for k in text:q.key({' ':'spc','.':'dot'}.get(k,k));time.sleep(.05)
  q.key('ret')
 def typed():line('run '+a.program)
 def start():
  """One more program: (row, task, its window's surface)."""
  s=len(t())
  if not a.program:
   palette_select(g['key'],'FocusProgram',commands);s=len(t());q.key('ret')
   m=g['wait'](rf'\[hello.ready\] target=(\d+) task=(\d+) surface=(\d+) bytes={len(TEXT)}',s,90)
   g['wait'](rf'\[display.text.committed\] target={m[1]} ',s,60);time.sleep(1)
   return int(m[1]),int(m[2]),int(m[3])
  typed()
  # Its main returned; the program now waits for its window to be closed.
  m=g['wait'](r'\[std\.exit\] target=(\d+) task=(\d+) status=0\n',s,300);time.sleep(1)
  return int(m[1]),int(m[2]),surface[int(m[1])]
 # The window is gone for its program (hello says so itself; for a disk program the
 # kernel has seen the run end). Neither waits for the row's release.
 gone=(lambda target,task:rf'\[app\.exit\.notice\] target={target} task={task} ') if a.program else (lambda target,task:rf'\[hello.closed\] target={target} task={task}')
 seen=set();stuck=[]
 try:
  try:
   g['wait'](r'\[app.private.retired\] target=41 ',0,120)
   for round_ in range(a.rounds):
    live=[]
    stuck=[]
    for _ in want:live.append(start())
    assert sorted(r[0] for r in live)==sorted(want),f'round {round_}: rows in use {sorted(r[0] for r in live)}, catalog {sorted(want)}'
    runs={(r[0],r[1]) for r in live};assert not runs&seen,f'round {round_}: a run was counted twice: {runs&seen}';seen|=runs
    # A person keeps asking after the last row is taken: each ask is refused, and says so.
    for _ in range(REFUSED if a.program else 0):
     s=len(t());typed();g['wait'](r'\[shell\.program\.denied\] reason=no_free_row rows=',s,60);time.sleep(1)
    # Close every window before looking at any release: the releases overlap.
    began=len(t());stuck=[(r[0],r[1]) for r in live]
    for target,task,sid in reversed(live):
     g['focus'](sid);time.sleep(.5);s=len(t());q.key('f11');g['wait'](gone(target,task),s,60)
    closed=time.monotonic()
    for target,task,_ in live:
     g['wait'](rf'\[app.private.retired\] target={target} task={task} ',began,240);stuck.remove((target,task))
    print('[rows.round] round=%d rows=%d released_in_s=%.1f'%(round_,len(live),time.monotonic()-closed),flush=True)
   # One more start after the last release: the machine still opens programs.
   stuck=[];last=start()
   assert last[:2] not in seen
   if a.program:
    # Background programs start on another core than Shell's while Shell's start still
    # holds their lock and copies the program file: the cores must not wait on each other.
    s=len(t());line('spawn hum 10');g['wait'](r'\[shell\.records\.spawned\] live=10\b',s,120)
    line('stopall force');time.sleep(5)
    s=len(t());line('records');m=g['wait'](r'\[records\.census\] live=(\d+) started=\d+ ended=\d+ capacity=\d+ pool_free=(\d+) pool_total=(\d+)',s,120)
    assert m[1]=='0' and m[2]==m[3],f'background programs left behind: {m[0]}'
  except BaseException:
   explain(t(),stuck);raise
  text=t()
  assert 'KERNEL PANIC'not in text
  assert '[service.hung]' not in text,'a service hung'
  # Every refusal, with how many programs had started and ended by then.
  started=ended=0;refusals=[]
  for line in text.splitlines():
   started+='[shell.program.launch]' in line;ended+='[app.private.retired]' in line
   if re.search(r'\[(?:shell\.program\.denied|shell\.launch\.denied|spindle\.program\.refused)\]',line):refusals.append(f'after {started} starts, {ended} releases: {line}')
  print(*refusals,sep='\n',flush=True)
  refused=len(re.findall(r'reason=no_free_row',text))
  # Each start asked for with every row in use is refused. One more may be: stdhello
  # asks Shell for a program that does not exist, and its last run is refused for want
  # of a row instead ([shell.launch.denied] reason=no_free_row).
  assert refused>=REFUSED*a.rounds if a.program else refused==0,f'{refused} starts refused for want of a row'
  count=lambda tag:len(re.findall(re.escape(tag),text))
  print({'ok':True,'program':a.program or 'hello','rows':len(want),'rounds':a.rounds,'runs':len(seen)+1,'exit_notices':count('[app.exit.notice]'),'acks':count('[app.service.ack]'),'reply_denied':count('[pdx.reply.denied]'),'refused':refused})
 finally:g['stop']()
if __name__=='__main__':main()
