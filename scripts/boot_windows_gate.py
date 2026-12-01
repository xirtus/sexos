#!/usr/bin/env python3
"""A real machine's first desktop (x17, 2026-11-24): boots once with CPUID's hypervisor
bit off, which is how the Shell tells a real PC from a VM, and checks that

- the kernel's timer took its rate from a real clock (`[timer.source]` names one and
  counts more than zero per ms), not the fixed fallback that made the x17's 1 ms tick
  ~417 ms;
- the legacy Quil exits before creating a surface;
- the Shell put Linen and Kaleidoscope away (`[shell.boot.windows] tidy=1
  minimized=0b11`) and gave Spindle the focus;
- Spindle still takes typing afterwards, and Spotlight opens GUI Quil;
- yellow minimizes that Quil run, while red honors the dirty-close warning and
  then retires the same run.

In a VM (every other gate) the Shell keeps the reference layout: `tidy=0
reason=virtual_machine`; the gate checks that too, from a second, ordinary boot."""
import argparse,os,re,shutil,sys
from pathlib import Path
from browser_gate_viewport import chrome_metrics
from install_program import install
from launcher_workflow_gate import pointer_click
from quil_autosave_gate import boot
from quil_workflow_gate import palette_commands, palette_select

ROOT=Path(__file__).resolve().parents[1]

def run(iso,disk,out,tag,cpu):
 os.environ['SEXOS_GATE_CPU']=cpu
 g=boot(iso,disk,out,tag,'1280x800')
 try:
  timer=g['wait'](r'\[timer\.source\] source=(\w+) per_ms=(\d+)',0,60)
  windows=g['wait'](r'\[shell\.boot\.windows\] tidy=(\d)[^\n]*',0,120)
  return g,timer,windows
 except BaseException:
  g['stop']();raise

def quil_controls(g):
 q=g['q'];start=g['size']()
 g['chord']('alt','spc',r'\[shell\.spotlight\] open=1')
 q.key_sequence(['q','u','i','l','ret'])
 launch=g['wait'](r'\[shell\.program\.launch\] target=(\d+) task=(\d+) surface=(\d+)',start,60)
 target,task,sid=launch.groups()
 g['wait'](rf'\[quil\.code\.ready\] target={target} task={task}',start,60)
 g['wait'](rf'\[display\.app\.pixels\] target={target} surface={sid} w=\d+ h=\d+',start,60)

 def control(index):
  geometry=chrome_metrics(g['text']())
  tiles=re.findall(rf'\[shell\.tile\.apply\] sid={sid} x=(-?\d+) y=(-?\d+) w=\d+ h=\d+',g['text']())
  x,y=map(int,tiles[-1])
  scale=geometry['scale'];width=geometry['target']
  pointer_click(q,x+scale+index*width+width//2,y+scale+width//2,
                (geometry['width'],geometry['height']),g['text'],g['wait'],lambda _:None)

 start=g['size']()
 control(1)
 g['wait'](rf'\[silk\.lifecycle\.minimize\.hidden\] sid={sid} frame=\d+',start,30)
 assert f'[shell.app.close.request] target={target} task={task}' not in g['since'](start)
 # Linen and Kaleidoscope may be ahead of Quil in frame order.
 for _ in range(3):
  palette_select(g['key'],'RestoreMinimized',palette_commands(ROOT))
  restored=g['key']('ret',r'\[silk\.lifecycle\.restore\.ok\] frame=\d+ sid=(\d+)')
  if restored[1]==sid:break
 else:raise AssertionError('Minimized Quil could not be restored')

 g['focus'](int(sid))
 g['key']('a',rf'\[shell\.program\.key\.up\] pd={target} task={task} code=0x1e .*status=0')
 start=g['size']()
 control(0)
 g['wait'](rf'\[shell\.app\.close\.declined\] target={target} task={task} reason=unsaved',start,30)
 assert '[shell.bg_apps.close]' not in g['since'](start)
 start=g['size']()
 control(0)
 g['wait'](rf'\[quil\.code\.closed\] target={target} task={task}',start,30)
 g['wait'](rf'\[app\.private\.retired\] target={target} task={task} ',start,30)

def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path)
 p.add_argument('--installed-iso',type=Path,help='Boot the hardware case with the installed module list')
 p.add_argument('--out',required=True,type=Path);a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
 base=os.environ.get('SEXOS_GATE_CPU','max,+pku,+rdseed')
 disk=a.out/'metal.img';shutil.copyfile(a.source_disk,disk)
 install(disk,[('quil',(ROOT/'iso_root/programs/quil').read_bytes())])
 g,timer,windows=run(a.installed_iso or a.iso,disk,a.out,'metal',base+',hypervisor=off')
 try:
  print(f'[boot.windows.gate] metal timer={timer[0]!r} windows={windows[0]!r}',flush=True)
  assert timer[1]!='none' and int(timer[2])>0,f'timer had no clock: {timer[0]}'
  assert windows[1]=='1',f'Shell kept the boot windows on a real machine: {windows[0]}'
  assert 'minimized=0b11 ' in windows[0],f'not every boot window was put away: {windows[0]}'
  assert 'spindle_focus=1' in windows[0],f'Spindle did not get the focus: {windows[0]}'
  if a.installed_iso:
   g['wait'](r'\[boot\.quil\.legacy\] target=9 admitted=0',0,10)
  else:
   g['wait'](r'\[quil\.legacy\.retired\] reason=native_desktop',0,10)
  startup=g['text']()
  assert '[quil.surface.visible.ok] sid=156' not in startup,'legacy Quil created a content surface'
  assert '[silk-shell.boot.surface.create] sid=201' not in startup,'Shell created a legacy Quil frame'
  assert '[quil.code.ready]' not in startup,'GUI Quil started unrequested'
  # The person types into Spindle straight away.
  s=g['size']();g['q'].key_sequence(['h','w'])
  g['wait'](r'\[spindle\.(text|line\.edit)',s,60)
  quil_controls(g)
 finally:
  g['stop']()
 disk=a.out/'vm.img';shutil.copyfile(a.source_disk,disk)
 g,timer,windows=run(a.iso,disk,a.out,'vm',base)
 try:
  g['wait'](r'\[quil\.surface\.visible\.ok\] sid=156',0,30)
  g['wait'](r'\[silk-shell\.boot\.surface\.create\] sid=201',0,30)
 finally:
  g['stop']()
 print(f'[boot.windows.gate] vm timer={timer[0]!r} windows={windows[0]!r}',flush=True)
 assert 'tidy=0 reason=virtual_machine' in windows[0],f'Shell changed the VM layout: {windows[0]}'
 print('[boot.windows.gate] ok=1',flush=True)

if __name__=='__main__':
 sys.exit(main())
