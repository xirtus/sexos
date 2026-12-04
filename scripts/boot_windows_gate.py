#!/usr/bin/env python3
"""Check boot visibility before app registration and after direct application paint."""
import argparse,os,re,shutil,sys
from pathlib import Path
from quil_autosave_gate import boot

def run(iso,disk,out,tag,cpu):
 os.environ['SEXOS_GATE_CPU']=cpu
 g=boot(iso,disk,out,tag,'1280x800',ready_pattern=r'\[silkshell.ready\]')
 try:
  timer=g['wait'](r'\[timer\.source\] source=(\w+) per_ms=(\d+)',0,60)
  windows=g['wait'](r'\[shell\.boot\.windows\] [^\n]*',0,120)
  return g,timer,windows
 except BaseException:
  g['stop']();raise

def main():
 p=argparse.ArgumentParser();p.add_argument('--iso',required=True,type=Path);p.add_argument('--source-disk',required=True,type=Path)
 p.add_argument('--out',required=True,type=Path);a=p.parse_args();a.out.mkdir(parents=True,exist_ok=True)
 base=os.environ.get('SEXOS_GATE_CPU','max,+pku,+rdseed')
 disk=a.out/'metal.img';shutil.copyfile(a.source_disk,disk)
 g,timer,windows=run(a.iso,disk,a.out,'metal',base+',hypervisor=off')
 try:
  print(f'[boot.windows.gate] metal timer={timer[0]!r} windows={windows[0]!r}',flush=True)
  assert timer[1]!='none' and int(timer[2])>0,f'timer had no clock: {timer[0]}'
  assert 'first_frame=hidden surfaces=200,201,300' in windows[0],windows[0]
  g['wait'](r'\[boot.firstpaint.display_surface\] ok=1 settings=current mode=light',0,90)
  g['wait'](r'\[bootgraph\.boot\.dormant\] target=kaleidoscope id=15 reason=quiet_desktop',0,90)
  g['wait'](r'\[sexbell\.ready\]',0,90)
  g['wait'](r'\[shell.boot.whorl\] open=1 surface=153',0,90)
  g['wait'](r'\[launcher\.action\] target=12 [^\n]*frame=153 [^\n]*focused=1',0,90)
  mark=g['size']()
  g['q'].key_sequence(['h','w'])
  g['wait'](r'\[spindle\.(text|line\.edit)',mark,60)
  log=g['text']()
  assert '[bootgraph.boot.handoff] target=kaleidoscope id=15 ' not in log
  assert '[browser.render.buffer.ready] virt=surface pfn=surface sid=300' not in log
  assert '[shell.app.registered.reply] target=15 ' not in log
  assert '[display.app.presented] target=15 surface=300 ' not in log
  assert '[silk-shell.boot.surface.create] sid=20' not in log
  assert '[silk-shell.boot.focus] sid=201 valid=1' not in log
 finally:
  g['stop']()
 disk=a.out/'vm.img';shutil.copyfile(a.source_disk,disk)
 g,timer,windows=run(a.iso,disk,a.out,'vm',base)
 try:
  g['wait'](r'\[bootgraph\.boot\.handoff\] target=kaleidoscope id=15 ',0,90)
 finally:
  g['stop']()
 print(f'[boot.windows.gate] vm timer={timer[0]!r} windows={windows[0]!r}',flush=True)
 assert 'reference_layout=1' in windows[0],f'Shell changed the VM layout: {windows[0]}'
 print('[boot.windows.gate] ok=1',flush=True)

if __name__=='__main__':
 sys.exit(main())
